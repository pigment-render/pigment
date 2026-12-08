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
- sharp from SVG is not included: it rasterises with librsvg, a different reference, and a planning review judged adding it premature.

## Machine

- CPU: Apple M4 (10 cores)
- OS: darwin 27.2.0 arm64
- Node: v22.20.0
- Rust: unknown
- Versions: @pigment/render 0.0.0, pigment-render crate 0.1.0, @resvg/resvg-js 2.6.2, @resvg/resvg-wasm 2.6.2
- Generated: 2026-12-08T07:35:56.220Z

## Scene sources

- Nebula scenes use Seedwall's real nebula draw() (src/generators/nebula.ts, Seedwall branch pigment-nebula).
- OG card background: bench/scenes/og-card.ts
- Noise texture: bench/scenes/noise.ts
- Plain gradient: bench/scenes/gradient.ts

## Nebula violet

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 485.0 | 40.8 (2.7 MB) | 525.9 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 1579.4 | 63.2 (2.7 MB) | 1642.6 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 42.8 | small 17.7 (3.0 MB); speed 1.3 (5.9 MB) | small 60.6; speed 44.1 | 52.55 | 98.957% | 100.000% | 6 | pass |
| Pigment WASM Exact | 633.3 | small 17.3 (3.0 MB); speed 1.2 (5.9 MB) | small 650.7; speed 634.6 | 61.66 | 99.985% | 100.000% | 4 | pass |

Pigment Exact is slower than resvg-js here on draw (633.3 vs 485.0 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 634.6 vs 525.9 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 2100.0 | 163.2 (9.9 MB) | 2263.3 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 6629.2 | 244.5 (9.9 MB) | 6873.6 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 199.3 | small 71.5 (11.9 MB); speed 6.2 (23.7 MB) | small 270.8; speed 205.6 | 52.90 | 99.311% | 100.000% | 5 | pass |
| Pigment WASM Exact | 2668.8 | small 71.5 (11.9 MB); speed 5.5 (23.7 MB) | small 2740.3; speed 2674.3 | 61.75 | 99.986% | 100.000% | 4 | pass |

Pigment Exact is slower than resvg-js here on draw (2668.8 vs 2100.0 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 2674.3 vs 2263.3 ms).

## Nebula Milky Way

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 687.8 | 47.7 (3.1 MB) | 735.5 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 2078.5 | 70.0 (3.1 MB) | 2148.5 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 65.8 | small 17.9 (3.0 MB); speed 1.3 (5.9 MB) | small 83.7; speed 67.1 | 50.37 | 98.128% | 99.992% | 10 | pass |
| Pigment WASM Exact | 898.4 | small 17.6 (3.1 MB); speed 1.3 (5.9 MB) | small 915.9; speed 899.7 | 60.18 | 99.987% | 100.000% | 3 | pass |

Pigment Exact is slower than resvg-js here on draw (898.4 vs 687.8 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 899.7 vs 735.5 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 3310.6 | 182.7 (11.4 MB) | 3493.4 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 8836.0 | 267.2 (11.4 MB) | 9103.2 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 328.0 | small 71.5 (12.0 MB); speed 5.4 (23.7 MB) | small 399.5; speed 333.4 | 50.75 | 98.775% | 99.999% | 6 | pass |
| Pigment WASM Exact | 3642.4 | small 71.1 (12.0 MB); speed 5.6 (23.7 MB) | small 3713.6; speed 3648.1 | 60.26 | 99.987% | 100.000% | 4 | pass |

Pigment Exact is slower than resvg-js here on draw (3642.4 vs 3310.6 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 3648.1 vs 3493.4 ms).

## OG card background

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 79.5 | 26.2 (911 KB) | 105.6 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 298.0 | 39.4 (911 KB) | 337.3 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 123.0 | small 15.4 (752 KB); speed 1.7 (5.9 MB) | small 138.3; speed 124.6 | 54.73 | 96.747% | 99.985% | 7 | pass |
| Pigment WASM Exact | 126.2 | small 15.2 (752 KB); speed 1.3 (5.9 MB) | small 141.4; speed 127.5 | 54.73 | 96.747% | 99.985% | 7 | pass |

Pigment Fast is slower than resvg-js here on draw (123.0 vs 79.5 ms).
Pigment Fast is slower than resvg-js here on draw plus encode (best 124.6 vs 105.6 ms).
Pigment Exact is slower than resvg-js here on draw (126.2 vs 79.5 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 127.5 vs 105.6 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 407.5 | 86.3 (2.3 MB) | 493.8 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 1327.2 | 130.7 (2.3 MB) | 1457.9 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 502.4 | small 47.3 (1.7 MB); speed 5.6 (23.7 MB) | small 549.7; speed 508.0 | 54.73 | 96.751% | 99.984% | 7 | pass |
| Pigment WASM Exact | 511.5 | small 47.2 (1.7 MB); speed 5.3 (23.7 MB) | small 558.8; speed 516.8 | 54.73 | 96.751% | 99.984% | 7 | pass |

Pigment Fast is slower than resvg-js here on draw (502.4 vs 407.5 ms).
Pigment Fast is slower than resvg-js here on draw plus encode (best 508.0 vs 493.8 ms).
Pigment Exact is slower than resvg-js here on draw (511.5 vs 407.5 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 516.8 vs 493.8 ms).

## Noise texture

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 411.5 | 45.5 (2.5 MB) | 457.1 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 988.9 | 66.1 (2.5 MB) | 1055.1 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 188.0 | small 21.0 (1.8 MB); speed 1.3 (5.9 MB) | small 209.0; speed 189.3 | 55.80 | 99.948% | 99.999% | 6 | pass |
| Pigment WASM Exact | 365.3 | small 20.7 (1.8 MB); speed 1.3 (5.9 MB) | small 386.0; speed 366.6 | exact | 100.000% | 100.000% | 0 | pass |


### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 1767.7 | 162.0 (7.9 MB) | 1929.6 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 4111.1 | 240.3 (7.9 MB) | 4351.4 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 747.8 | small 81.1 (5.8 MB); speed 6.0 (23.7 MB) | small 828.9; speed 753.9 | 56.34 | 99.899% | 99.989% | 11 | pass |
| Pigment WASM Exact | 1488.4 | small 82.8 (6.0 MB); speed 5.4 (23.7 MB) | small 1571.2; speed 1493.8 | exact | 100.000% | 100.000% | 0 | pass |


## Plain gradient

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 7.3 | 17.7 (363 KB) | 25.1 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 20.6 | 27.6 (363 KB) | 48.2 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 6.3 | small 11.6 (252 KB); speed 2.0 (5.9 MB) | small 17.9; speed 8.3 | 64.63 | 100.000% | 100.000% | 1 | pass |
| Pigment WASM Exact | 11.8 | small 10.6 (471 KB); speed 1.5 (5.9 MB) | small 22.4; speed 13.3 | exact | 100.000% | 100.000% | 0 | pass |

Pigment Exact is slower than resvg-js here on draw (11.8 vs 7.3 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 32.3 | 68.7 (830 KB) | 100.9 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 80.7 | 102.3 (830 KB) | 183.0 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 24.3 | small 24.1 (587 KB); speed 5.4 (23.7 MB) | small 48.3; speed 29.6 | 67.64 | 100.000% | 100.000% | 1 | pass |
| Pigment WASM Exact | 40.1 | small 34.2 (1.0 MB); speed 5.2 (23.7 MB) | small 74.4; speed 45.4 | exact | 100.000% | 100.000% | 0 | pass |

Pigment Exact is slower than resvg-js here on draw (40.1 vs 32.3 ms).

## Native Rust (a Rust copy of the scene, not comparable to the rows above)

These rows come from one run of `cargo run --release --bin nebula-bench`, which draws its own Rust copy of the nebula violet scene at 1920x1080 (not Seedwall's draw code, not the SvgCanvas SVG) and does its own warm-up and median of 9. Its fidelity is measured against Pigment native Exact on that Rust scene, not against resvg-js, so there is no bar verdict here.

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | Fidelity vs Pigment Exact |
|---|---|---|---|---|
| Pigment native Fast | 31.7 | small 8.8 (3.0 MB); speed 0.9 (5.9 MB) | small 40.5; speed 32.6 | PSNR 52.38 dB, 98.878% within 2, 99.999% within 4, max error 5 |
| Pigment native Exact | 519.6 | small 8.9 (3.0 MB); speed 0.9 (5.9 MB) | small 528.5; speed 520.5 | not measured (it is the reference) |

## Known misses

Every Pigment WASM row meets the bar.

## Reading the numbers

- Numbers depend on the machine. Rerun on yours before quoting them.
