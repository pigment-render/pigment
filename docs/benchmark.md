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
- Rust: rustc 1.100.1 (20ddd0171 2026-11-25)
- Versions: @pigment/render 0.0.0, pigment-render crate 0.1.0, @resvg/resvg-js 2.6.2, @resvg/resvg-wasm 2.6.2
- Generated: 2026-12-07T21:03:20.000Z
- Native Rust rows taken separately: 2026-12-07T21:04:46.017Z (repository at 203e606)

## Scene sources

- Nebula scenes use Seedwall's real nebula draw() (src/generators/nebula.ts, Seedwall branch pigment-nebula).
- OG card background: bench/scenes/og-card.ts
- Noise texture: bench/scenes/noise.ts
- Plain gradient: bench/scenes/gradient.ts

## Nebula violet

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 507.3 | 43.2 (2.7 MB) | 550.5 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 1626.2 | 64.0 (2.7 MB) | 1690.2 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 78.1 | small 18.1 (3.0 MB); speed 9.0 (7.6 MB) | small 96.2; speed 87.1 | 52.85 | 99.173% | 100.000% | 5 | pass |
| Pigment WASM Exact | 685.9 | small 17.9 (3.0 MB); speed 8.7 (7.6 MB) | small 703.7; speed 694.6 | 61.66 | 99.985% | 100.000% | 4 | pass |

Pigment Exact is slower than resvg-js here on draw (685.9 vs 507.3 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 694.6 vs 550.5 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 2136.4 | 164.2 (9.9 MB) | 2300.6 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 6887.7 | 243.2 (9.9 MB) | 7130.9 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 336.2 | small 72.8 (11.9 MB); speed 35.2 (30.4 MB) | small 409.0; speed 371.4 | 53.10 | 99.440% | 100.000% | 5 | pass |
| Pigment WASM Exact | 2802.0 | small 72.7 (11.9 MB); speed 35.1 (30.3 MB) | small 2874.7; speed 2837.1 | 61.75 | 99.986% | 100.000% | 4 | pass |

Pigment Exact is slower than resvg-js here on draw (2802.0 vs 2136.4 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 2837.1 vs 2300.6 ms).

## Nebula Milky Way

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 697.6 | 47.5 (3.1 MB) | 745.1 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 2115.7 | 70.1 (3.1 MB) | 2185.7 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 108.5 | small 18.1 (3.0 MB); speed 9.0 (8.2 MB) | small 126.6; speed 117.5 | 50.60 | 98.547% | 100.000% | 5 | pass |
| Pigment WASM Exact | 912.4 | small 17.8 (3.1 MB); speed 9.0 (8.2 MB) | small 930.2; speed 921.4 | 60.18 | 99.987% | 100.000% | 3 | pass |

Pigment Exact is slower than resvg-js here on draw (912.4 vs 697.6 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 921.4 vs 745.1 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 3391.6 | 183.3 (11.4 MB) | 3574.9 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 9050.1 | 266.1 (11.4 MB) | 9316.2 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 497.2 | small 72.9 (12.0 MB); speed 35.8 (32.9 MB) | small 570.2; speed 533.1 | 50.91 | 99.042% | 100.000% | 6 | pass |
| Pigment WASM Exact | 3811.3 | small 72.2 (12.0 MB); speed 35.8 (32.9 MB) | small 3883.4; speed 3847.1 | 60.26 | 99.987% | 100.000% | 4 | pass |

Pigment Exact is slower than resvg-js here on draw (3811.3 vs 3391.6 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 3847.1 vs 3574.9 ms).

## OG card background

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 81.5 | 26.6 (911 KB) | 108.1 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 302.5 | 39.6 (911 KB) | 342.2 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 128.0 | small 15.6 (752 KB); speed 8.8 (8.3 MB) | small 143.6; speed 136.8 | 54.73 | 96.747% | 99.985% | 7 | pass |
| Pigment WASM Exact | 128.1 | small 15.4 (752 KB); speed 8.7 (8.3 MB) | small 143.5; speed 136.8 | 54.73 | 96.747% | 99.985% | 7 | pass |

Pigment Fast is slower than resvg-js here on draw (128.0 vs 81.5 ms).
Pigment Fast is slower than resvg-js here on draw plus encode (best 136.8 vs 108.1 ms).
Pigment Exact is slower than resvg-js here on draw (128.1 vs 81.5 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 136.8 vs 108.1 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 432.3 | 87.0 (2.3 MB) | 519.3 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 1367.5 | 133.2 (2.3 MB) | 1500.7 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 541.7 | small 47.8 (1.7 MB); speed 35.0 (33.2 MB) | small 589.5; speed 576.7 | 54.73 | 96.751% | 99.984% | 7 | pass |
| Pigment WASM Exact | 554.4 | small 47.5 (1.7 MB); speed 34.0 (33.2 MB) | small 601.9; speed 588.4 | 54.73 | 96.751% | 99.984% | 7 | pass |

Pigment Fast is slower than resvg-js here on draw (541.7 vs 432.3 ms).
Pigment Fast is slower than resvg-js here on draw plus encode (best 576.7 vs 519.3 ms).
Pigment Exact is slower than resvg-js here on draw (554.4 vs 432.3 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 588.4 vs 519.3 ms).

## Noise texture

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 415.1 | 50.0 (2.5 MB) | 465.1 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 996.4 | 65.8 (2.5 MB) | 1062.2 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 197.8 | small 21.2 (1.8 MB); speed 9.4 (8.5 MB) | small 219.0; speed 207.2 | 55.80 | 99.948% | 99.999% | 6 | pass |
| Pigment WASM Exact | 370.4 | small 20.9 (1.8 MB); speed 9.1 (8.5 MB) | small 391.3; speed 379.6 | exact | 100.000% | 100.000% | 0 | pass |


### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 1770.7 | 164.8 (7.9 MB) | 1935.5 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 4132.1 | 233.0 (7.9 MB) | 4365.1 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 781.1 | small 81.2 (5.8 MB); speed 37.0 (33.8 MB) | small 862.3; speed 818.1 | 56.34 | 99.899% | 99.989% | 11 | pass |
| Pigment WASM Exact | 1484.4 | small 81.3 (6.0 MB); speed 35.8 (33.8 MB) | small 1565.7; speed 1520.2 | exact | 100.000% | 100.000% | 0 | pass |


## Plain gradient

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 7.5 | 17.8 (363 KB) | 25.2 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 20.4 | 27.3 (363 KB) | 47.8 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 10.3 | small 10.0 (471 KB); speed 8.5 (8.7 MB) | small 20.4; speed 18.8 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Exact | 10.3 | small 10.0 (471 KB); speed 8.4 (8.7 MB) | small 20.2; speed 18.6 | exact | 100.000% | 100.000% | 0 | pass |

Pigment Fast is slower than resvg-js here on draw (10.3 vs 7.5 ms).
Pigment Exact is slower than resvg-js here on draw (10.3 vs 7.5 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 30.5 | 67.4 (830 KB) | 97.9 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 81.2 | 102.2 (830 KB) | 183.4 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 41.2 | small 34.4 (1.0 MB); speed 34.8 (34.9 MB) | small 75.6; speed 76.0 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Exact | 41.2 | small 34.4 (1.0 MB); speed 34.0 (34.9 MB) | small 75.6; speed 75.2 | exact | 100.000% | 100.000% | 0 | pass |

Pigment Fast is slower than resvg-js here on draw (41.2 vs 30.5 ms).
Pigment Exact is slower than resvg-js here on draw (41.2 vs 30.5 ms).

## Native Rust (a Rust copy of the scene, not comparable to the rows above)

These rows come from one run of `cargo run --release --bin nebula-bench`, which draws its own Rust copy of the nebula violet scene at 1920x1080 (not Seedwall's draw code, not the SvgCanvas SVG) and does its own warm-up and median of 9. These rows were taken in a separate pass at 2026-12-07T21:04:46.017Z, not in the run at 2026-12-07T21:03:20.000Z that produced the other tables. Its fidelity is measured against Pigment native Exact on that Rust scene, not against resvg-js, so there is no bar verdict here.

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | Fidelity vs Pigment Exact |
|---|---|---|---|---|
| Pigment native Fast | 50.7 | small 9.0 (3.0 MB); speed 5.3 (7.6 MB) | small 59.7; speed 56.0 | PSNR 52.69 dB, 99.134% within 2, 100.000% within 4, max error 5 |
| Pigment native Exact | 533.0 | small 9.0 (3.0 MB); speed 5.4 (7.6 MB) | small 542.0; speed 538.4 | not measured (it is the reference) |

## Known misses

Every Pigment WASM row meets the bar.

## Reading the numbers

- Numbers depend on the machine. Rerun on yours before quoting them.
