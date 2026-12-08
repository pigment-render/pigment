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
- Generated: 2026-12-08T14:25:09.786Z

## Scene sources

- Nebula scenes use Seedwall's real nebula draw() (src/generators/nebula.ts, Seedwall branch pigment-nebula).
- OG card background: bench/scenes/og-card.ts
- Noise texture: bench/scenes/noise.ts
- Plain gradient: bench/scenes/gradient.ts

## Nebula violet

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 508.8 | 43.3 (2.7 MB) | 552.1 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 1626.0 | 64.2 (2.7 MB) | 1690.2 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 53.6 | small 18.0 (3.0 MB); speed 1.4 (5.9 MB) | small 71.6; speed 55.0 | 53.73 | 99.674% | 100.000% | 5 | pass |
| Pigment WASM Exact | 686.1 | small 18.2 (3.0 MB); speed 1.3 (5.9 MB) | small 704.4; speed 687.4 | 61.66 | 99.985% | 100.000% | 4 | pass |
| Pigment WASM Turbo | 35.9 | small 18.4 (3.0 MB); speed 1.3 (5.9 MB) | small 54.4; speed 37.2 | 53.68 | 99.721% | 100.000% | 4 | pass (not gated) |

Pigment Exact is slower than resvg-js here on draw (686.1 vs 508.8 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 687.4 vs 552.1 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 2169.3 | 170.1 (9.9 MB) | 2339.4 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 6880.9 | 245.2 (9.9 MB) | 7126.1 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 182.0 | small 81.6 (11.9 MB); speed 6.4 (23.7 MB) | small 263.6; speed 188.5 | 53.96 | 99.761% | 100.000% | 5 | pass |
| Pigment WASM Exact | 2901.3 | small 72.1 (11.9 MB); speed 6.1 (23.7 MB) | small 2973.5; speed 2907.5 | 61.75 | 99.986% | 100.000% | 4 | pass |
| Pigment WASM Turbo | 114.4 | small 73.0 (11.9 MB); speed 5.7 (23.7 MB) | small 187.5; speed 120.2 | 53.96 | 99.816% | 100.000% | 4 | pass (not gated) |

Pigment Exact is slower than resvg-js here on draw (2901.3 vs 2169.3 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 2907.5 vs 2339.4 ms).

## Nebula Milky Way

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 720.7 | 48.2 (3.1 MB) | 768.8 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 2100.0 | 70.3 (3.1 MB) | 2170.2 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 84.3 | small 19.1 (3.0 MB); speed 1.5 (5.9 MB) | small 103.3; speed 85.8 | 52.12 | 99.575% | 100.000% | 4 | pass |
| Pigment WASM Exact | 926.8 | small 17.7 (3.1 MB); speed 1.3 (5.9 MB) | small 944.5; speed 928.1 | 60.18 | 99.987% | 100.000% | 3 | pass |
| Pigment WASM Turbo | 49.3 | small 17.9 (3.0 MB); speed 1.3 (5.9 MB) | small 67.2; speed 50.6 | 52.12 | 99.593% | 99.994% | 9 | pass (not gated) |

Pigment Exact is slower than resvg-js here on draw (926.8 vs 720.7 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 928.1 vs 768.8 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 3397.2 | 182.5 (11.4 MB) | 3579.7 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 8952.4 | 268.6 (11.4 MB) | 9221.0 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 260.9 | small 73.6 (12.0 MB); speed 7.2 (23.7 MB) | small 334.6; speed 268.1 | 52.38 | 99.704% | 100.000% | 5 | pass |
| Pigment WASM Exact | 3639.9 | small 71.3 (12.0 MB); speed 5.3 (23.7 MB) | small 3711.2; speed 3645.2 | 60.26 | 99.987% | 100.000% | 4 | pass |
| Pigment WASM Turbo | 143.0 | small 72.3 (12.0 MB); speed 5.9 (23.7 MB) | small 215.2; speed 148.8 | 52.39 | 99.750% | 100.000% | 5 | pass (not gated) |

Pigment Exact is slower than resvg-js here on draw (3639.9 vs 3397.2 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 3645.2 vs 3579.7 ms).

## OG card background

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 83.7 | 27.3 (911 KB) | 111.0 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 303.7 | 39.7 (911 KB) | 343.5 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 125.9 | small 15.8 (752 KB); speed 1.5 (5.9 MB) | small 141.7; speed 127.5 | 54.73 | 96.747% | 99.985% | 7 | pass |
| Pigment WASM Exact | 136.2 | small 15.5 (752 KB); speed 1.4 (5.9 MB) | small 151.7; speed 137.6 | 54.73 | 96.747% | 99.985% | 7 | pass |
| Pigment WASM Turbo | 126.0 | small 15.4 (752 KB); speed 1.3 (5.9 MB) | small 141.4; speed 127.3 | 54.73 | 96.747% | 99.985% | 7 | pass (not gated) |

Pigment Fast is slower than resvg-js here on draw (125.9 vs 83.7 ms).
Pigment Fast is slower than resvg-js here on draw plus encode (best 127.5 vs 111.0 ms).
Pigment Exact is slower than resvg-js here on draw (136.2 vs 83.7 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 137.6 vs 111.0 ms).
Pigment Turbo is slower than resvg-js here on draw (126.0 vs 83.7 ms).
Pigment Turbo is slower than resvg-js here on draw plus encode (best 127.3 vs 111.0 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 432.8 | 97.6 (2.3 MB) | 530.5 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 1350.8 | 132.1 (2.3 MB) | 1482.9 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 510.8 | small 47.8 (1.7 MB); speed 5.4 (23.7 MB) | small 558.6; speed 516.2 | 54.73 | 96.751% | 99.984% | 7 | pass |
| Pigment WASM Exact | 511.5 | small 47.9 (1.7 MB); speed 5.6 (23.7 MB) | small 559.4; speed 517.1 | 54.73 | 96.751% | 99.984% | 7 | pass |
| Pigment WASM Turbo | 510.8 | small 47.9 (1.7 MB); speed 5.5 (23.7 MB) | small 558.8; speed 516.4 | 54.73 | 96.751% | 99.984% | 7 | pass (not gated) |

Pigment Fast is slower than resvg-js here on draw (510.8 vs 432.8 ms).
Pigment Exact is slower than resvg-js here on draw (511.5 vs 432.8 ms).
Pigment Turbo is slower than resvg-js here on draw (510.8 vs 432.8 ms).

## Noise texture

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 413.0 | 45.7 (2.5 MB) | 458.7 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 1039.7 | 65.8 (2.5 MB) | 1105.5 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 188.5 | small 21.0 (1.8 MB); speed 1.3 (5.9 MB) | small 209.5; speed 189.8 | 55.94 | 99.946% | 99.999% | 6 | pass |
| Pigment WASM Exact | 366.9 | small 20.8 (1.8 MB); speed 1.3 (5.9 MB) | small 387.7; speed 368.2 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Turbo | 187.6 | small 21.0 (1.8 MB); speed 1.3 (5.9 MB) | small 208.6; speed 188.9 | 55.94 | 99.946% | 99.999% | 6 | pass (not gated) |


### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 1803.2 | 165.0 (7.9 MB) | 1968.2 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 4104.1 | 233.7 (7.9 MB) | 4337.8 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 757.9 | small 82.9 (5.8 MB); speed 6.2 (23.7 MB) | small 840.8; speed 764.1 | 56.55 | 99.898% | 99.989% | 11 | pass |
| Pigment WASM Exact | 1493.9 | small 82.3 (6.0 MB); speed 5.4 (23.7 MB) | small 1576.2; speed 1499.3 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Turbo | 758.7 | small 82.4 (5.8 MB); speed 5.5 (23.7 MB) | small 841.1; speed 764.2 | 56.55 | 99.898% | 99.989% | 11 | pass (not gated) |


## Plain gradient

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 7.3 | 17.8 (363 KB) | 25.1 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 20.2 | 27.3 (363 KB) | 47.6 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 10.1 | small 10.0 (471 KB); speed 1.3 (5.9 MB) | small 20.1; speed 11.4 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Exact | 10.2 | small 10.0 (471 KB); speed 1.3 (5.9 MB) | small 20.2; speed 11.5 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Turbo | 10.2 | small 10.0 (471 KB); speed 1.3 (5.9 MB) | small 20.1; speed 11.4 | exact | 100.000% | 100.000% | 0 | pass (not gated) |

Pigment Fast is slower than resvg-js here on draw (10.1 vs 7.3 ms).
Pigment Exact is slower than resvg-js here on draw (10.2 vs 7.3 ms).
Pigment Turbo is slower than resvg-js here on draw (10.2 vs 7.3 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 31.0 | 67.1 (830 KB) | 98.1 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 80.9 | 102.2 (830 KB) | 183.0 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 40.6 | small 34.2 (1.0 MB); speed 5.3 (23.7 MB) | small 74.8; speed 45.9 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Exact | 40.9 | small 34.2 (1.0 MB); speed 5.3 (23.7 MB) | small 75.1; speed 46.1 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Turbo | 40.4 | small 34.2 (1.0 MB); speed 5.4 (23.7 MB) | small 74.6; speed 45.8 | exact | 100.000% | 100.000% | 0 | pass (not gated) |

Pigment Fast is slower than resvg-js here on draw (40.6 vs 31.0 ms).
Pigment Exact is slower than resvg-js here on draw (40.9 vs 31.0 ms).
Pigment Turbo is slower than resvg-js here on draw (40.4 vs 31.0 ms).

## Native Rust (a Rust copy of the scene, not comparable to the rows above)

These rows come from one run of `cargo run --release --bin nebula-bench`, which draws its own Rust copy of the nebula violet scene at 1920x1080 (not Seedwall's draw code, not the SvgCanvas SVG) and does its own warm-up and median of 9. Its fidelity is measured against Pigment native Exact on that Rust scene, not against resvg-js, so there is no bar verdict here.

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | Fidelity vs Pigment Exact |
|---|---|---|---|---|
| Pigment native Fast | 43.2 | small 8.9 (3.0 MB); speed 0.9 (5.9 MB) | small 52.1; speed 44.1 | PSNR 53.85 dB, 99.769% within 2, 100.000% within 4, max error 4 |
| Pigment native Exact | 514.5 | small 9.0 (3.0 MB); speed 1.0 (5.9 MB) | small 523.5; speed 515.5 | not measured (it is the reference) |

## Known misses

Every Pigment WASM row meets the bar, Turbo included.

## Reading the numbers

- Numbers depend on the machine. Rerun on yours before quoting them.
