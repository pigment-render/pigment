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
- Generated: 2026-12-08T09:04:47.631Z

## Scene sources

- Nebula scenes use Seedwall's real nebula draw() (src/generators/nebula.ts, Seedwall branch pigment-nebula).
- OG card background: bench/scenes/og-card.ts
- Noise texture: bench/scenes/noise.ts
- Plain gradient: bench/scenes/gradient.ts

## Nebula violet

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 507.9 | 43.4 (2.7 MB) | 551.3 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 1628.0 | 64.1 (2.7 MB) | 1692.1 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 63.2 | small 18.0 (3.0 MB); speed 1.4 (5.9 MB) | small 81.1; speed 64.6 | 52.77 | 99.157% | 100.000% | 5 | pass |
| Pigment WASM Exact | 678.7 | small 17.9 (3.0 MB); speed 1.3 (5.9 MB) | small 696.6; speed 680.0 | 61.66 | 99.985% | 100.000% | 4 | pass |

Pigment Exact is slower than resvg-js here on draw (678.7 vs 507.9 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 680.0 vs 551.3 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 2136.0 | 164.4 (9.9 MB) | 2300.5 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 6652.1 | 243.4 (9.9 MB) | 6895.4 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 271.6 | small 72.3 (11.9 MB); speed 6.0 (23.7 MB) | small 343.9; speed 277.6 | 53.05 | 99.434% | 100.000% | 5 | pass |
| Pigment WASM Exact | 2712.3 | small 72.0 (11.9 MB); speed 5.4 (23.7 MB) | small 2784.2; speed 2717.7 | 61.75 | 99.986% | 100.000% | 4 | pass |

Pigment Exact is slower than resvg-js here on draw (2712.3 vs 2136.0 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 2717.7 vs 2300.5 ms).

## Nebula Milky Way

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 686.6 | 47.6 (3.1 MB) | 734.2 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 2079.7 | 70.0 (3.1 MB) | 2149.6 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 96.1 | small 17.9 (3.0 MB); speed 1.3 (5.9 MB) | small 114.0; speed 97.4 | 50.57 | 98.511% | 99.999% | 5 | pass |
| Pigment WASM Exact | 903.1 | small 17.6 (3.1 MB); speed 1.3 (5.9 MB) | small 920.7; speed 904.4 | 60.18 | 99.987% | 100.000% | 3 | pass |

Pigment Exact is slower than resvg-js here on draw (903.1 vs 686.6 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 904.4 vs 734.2 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 3315.0 | 182.6 (11.4 MB) | 3497.6 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 8842.7 | 266.8 (11.4 MB) | 9109.5 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 443.1 | small 72.3 (12.0 MB); speed 5.3 (23.7 MB) | small 515.4; speed 448.4 | 50.90 | 99.026% | 100.000% | 6 | pass |
| Pigment WASM Exact | 3611.6 | small 71.5 (12.0 MB); speed 5.4 (23.7 MB) | small 3683.1; speed 3617.0 | 60.26 | 99.987% | 100.000% | 4 | pass |

Pigment Exact is slower than resvg-js here on draw (3611.6 vs 3315.0 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 3617.0 vs 3497.6 ms).

## OG card background

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 77.7 | 26.2 (911 KB) | 103.9 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 298.5 | 39.4 (911 KB) | 337.9 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 125.1 | small 15.4 (752 KB); speed 1.3 (5.9 MB) | small 140.5; speed 126.3 | 54.73 | 96.747% | 99.985% | 7 | pass |
| Pigment WASM Exact | 125.7 | small 15.3 (752 KB); speed 1.3 (5.9 MB) | small 141.1; speed 127.0 | 54.73 | 96.747% | 99.985% | 7 | pass |

Pigment Fast is slower than resvg-js here on draw (125.1 vs 77.7 ms).
Pigment Fast is slower than resvg-js here on draw plus encode (best 126.3 vs 103.9 ms).
Pigment Exact is slower than resvg-js here on draw (125.7 vs 77.7 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 127.0 vs 103.9 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 411.5 | 86.6 (2.3 MB) | 498.1 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 1335.0 | 131.2 (2.3 MB) | 1466.2 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 509.6 | small 47.8 (1.7 MB); speed 5.5 (23.7 MB) | small 557.5; speed 515.2 | 54.73 | 96.751% | 99.984% | 7 | pass |
| Pigment WASM Exact | 510.2 | small 47.6 (1.7 MB); speed 5.3 (23.7 MB) | small 557.7; speed 515.5 | 54.73 | 96.751% | 99.984% | 7 | pass |

Pigment Fast is slower than resvg-js here on draw (509.6 vs 411.5 ms).
Pigment Fast is slower than resvg-js here on draw plus encode (best 515.2 vs 498.1 ms).
Pigment Exact is slower than resvg-js here on draw (510.2 vs 411.5 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 515.5 vs 498.1 ms).

## Noise texture

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 412.1 | 45.7 (2.5 MB) | 457.8 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 992.1 | 65.9 (2.5 MB) | 1058.0 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 188.1 | small 21.2 (1.8 MB); speed 1.3 (5.9 MB) | small 209.3; speed 189.4 | 55.80 | 99.948% | 99.999% | 6 | pass |
| Pigment WASM Exact | 363.6 | small 21.0 (1.8 MB); speed 1.3 (5.9 MB) | small 384.5; speed 364.8 | exact | 100.000% | 100.000% | 0 | pass |


### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 1757.1 | 162.4 (7.9 MB) | 1919.5 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 4102.3 | 233.6 (7.9 MB) | 4335.9 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 748.1 | small 81.7 (5.8 MB); speed 5.4 (23.7 MB) | small 829.9; speed 753.5 | 56.34 | 99.899% | 99.989% | 11 | pass |
| Pigment WASM Exact | 1470.7 | small 81.9 (6.0 MB); speed 5.4 (23.7 MB) | small 1552.6; speed 1476.1 | exact | 100.000% | 100.000% | 0 | pass |


## Plain gradient

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 7.0 | 17.7 (363 KB) | 24.7 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 20.4 | 27.4 (363 KB) | 47.7 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 10.0 | small 10.1 (471 KB); speed 1.3 (5.9 MB) | small 20.1; speed 11.3 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Exact | 10.0 | small 10.1 (471 KB); speed 1.3 (5.9 MB) | small 20.1; speed 11.3 | exact | 100.000% | 100.000% | 0 | pass |

Pigment Fast is slower than resvg-js here on draw (10.0 vs 7.0 ms).
Pigment Exact is slower than resvg-js here on draw (10.0 vs 7.0 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 30.9 | 67.3 (830 KB) | 98.2 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 82.0 | 101.9 (830 KB) | 183.9 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 40.0 | small 34.6 (1.0 MB); speed 5.3 (23.7 MB) | small 74.6; speed 45.3 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Exact | 40.7 | small 34.6 (1.0 MB); speed 5.6 (23.7 MB) | small 75.3; speed 46.3 | exact | 100.000% | 100.000% | 0 | pass |

Pigment Fast is slower than resvg-js here on draw (40.0 vs 30.9 ms).
Pigment Exact is slower than resvg-js here on draw (40.7 vs 30.9 ms).

## Native Rust (a Rust copy of the scene, not comparable to the rows above)

These rows come from one run of `cargo run --release --bin nebula-bench`, which draws its own Rust copy of the nebula violet scene at 1920x1080 (not Seedwall's draw code, not the SvgCanvas SVG) and does its own warm-up and median of 9. Its fidelity is measured against Pigment native Exact on that Rust scene, not against resvg-js, so there is no bar verdict here.

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | Fidelity vs Pigment Exact |
|---|---|---|---|---|
| Pigment native Fast | 42.3 | small 9.1 (3.0 MB); speed 0.9 (5.9 MB) | small 51.4; speed 43.2 | PSNR 52.61 dB, 99.118% within 2, 100.000% within 4, max error 5 |
| Pigment native Exact | 506.2 | small 9.0 (3.0 MB); speed 1.0 (5.9 MB) | small 515.2; speed 507.2 | not measured (it is the reference) |

## Known misses

Every Pigment WASM row meets the bar.

## Reading the numbers

- Numbers depend on the machine. Rerun on yours before quoting them.
