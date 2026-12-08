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
- Generated: 2026-12-08T15:21:59.704Z

## Scene sources

- Nebula scenes use Seedwall's real nebula draw() (src/generators/nebula.ts, Seedwall branch pigment-nebula).
- OG card background: bench/scenes/og-card.ts
- Noise texture: bench/scenes/noise.ts
- Plain gradient: bench/scenes/gradient.ts

## Nebula violet

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 568.6 | 45.5 (2.7 MB) | 614.1 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 1731.7 | 66.7 (2.7 MB) | 1798.4 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 45.7 | small 19.0 (3.0 MB); speed 1.6 (5.9 MB) | small 64.7; speed 47.3 | 53.73 | 99.674% | 100.000% | 5 | pass |
| Pigment WASM Exact | 719.6 | small 18.9 (3.0 MB); speed 1.8 (5.9 MB) | small 738.5; speed 721.4 | 61.66 | 99.985% | 100.000% | 4 | pass |
| Pigment WASM Turbo | 30.1 | small 18.8 (3.0 MB); speed 1.4 (5.9 MB) | small 48.9; speed 31.5 | 53.68 | 99.721% | 100.000% | 4 | pass (not gated) |

Pigment Exact is slower than resvg-js here on draw (719.6 vs 568.6 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 721.4 vs 614.1 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 2259.6 | 172.2 (9.9 MB) | 2431.8 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 7010.5 | 258.8 (9.9 MB) | 7269.3 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 144.2 | small 75.6 (11.9 MB); speed 7.0 (23.7 MB) | small 219.8; speed 151.2 | 53.96 | 99.761% | 100.000% | 5 | pass |
| Pigment WASM Exact | 2927.5 | small 76.9 (11.9 MB); speed 7.3 (23.7 MB) | small 3004.4; speed 2934.7 | 61.75 | 99.986% | 100.000% | 4 | pass |
| Pigment WASM Turbo | 88.5 | small 75.8 (11.9 MB); speed 7.2 (23.7 MB) | small 164.3; speed 95.7 | 53.96 | 99.816% | 100.000% | 4 | pass (not gated) |

Pigment Exact is slower than resvg-js here on draw (2927.5 vs 2259.6 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 2934.7 vs 2431.8 ms).

## Nebula Milky Way

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 735.2 | 49.5 (3.1 MB) | 784.7 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 2200.9 | 74.9 (3.1 MB) | 2275.8 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 69.6 | small 18.9 (3.0 MB); speed 1.7 (5.9 MB) | small 88.5; speed 71.3 | 52.12 | 99.575% | 100.000% | 4 | pass |
| Pigment WASM Exact | 958.9 | small 19.3 (3.1 MB); speed 1.7 (5.9 MB) | small 978.2; speed 960.6 | 60.18 | 99.987% | 100.000% | 3 | pass |
| Pigment WASM Turbo | 42.5 | small 18.8 (3.0 MB); speed 1.7 (5.9 MB) | small 61.4; speed 44.2 | 52.12 | 99.593% | 99.994% | 9 | pass (not gated) |

Pigment Exact is slower than resvg-js here on draw (958.9 vs 735.2 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 960.6 vs 784.7 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 3602.2 | 191.7 (11.4 MB) | 3793.9 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 9338.8 | 277.9 (11.4 MB) | 9616.6 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 213.0 | small 76.1 (12.0 MB); speed 7.5 (23.7 MB) | small 289.1; speed 220.5 | 52.38 | 99.704% | 100.000% | 5 | pass |
| Pigment WASM Exact | 3852.4 | small 75.4 (12.0 MB); speed 7.3 (23.7 MB) | small 3927.8; speed 3859.7 | 60.26 | 99.987% | 100.000% | 4 | pass |
| Pigment WASM Turbo | 115.7 | small 75.5 (12.0 MB); speed 6.8 (23.7 MB) | small 191.2; speed 122.5 | 52.39 | 99.750% | 100.000% | 5 | pass (not gated) |

Pigment Exact is slower than resvg-js here on draw (3852.4 vs 3602.2 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 3859.7 vs 3793.9 ms).

## OG card background

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 83.5 | 27.5 (911 KB) | 111.0 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 313.7 | 40.7 (911 KB) | 354.4 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 134.4 | small 16.3 (752 KB); speed 2.0 (5.9 MB) | small 150.6; speed 136.4 | 54.73 | 96.747% | 99.985% | 7 | pass |
| Pigment WASM Exact | 133.6 | small 16.2 (752 KB); speed 1.4 (5.9 MB) | small 149.8; speed 135.0 | 54.73 | 96.747% | 99.985% | 7 | pass |
| Pigment WASM Turbo | 134.3 | small 16.4 (752 KB); speed 1.4 (5.9 MB) | small 150.7; speed 135.7 | 54.73 | 96.747% | 99.985% | 7 | pass (not gated) |

Pigment Fast is slower than resvg-js here on draw (134.4 vs 83.5 ms).
Pigment Fast is slower than resvg-js here on draw plus encode (best 136.4 vs 111.0 ms).
Pigment Exact is slower than resvg-js here on draw (133.6 vs 83.5 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 135.0 vs 111.0 ms).
Pigment Turbo is slower than resvg-js here on draw (134.3 vs 83.5 ms).
Pigment Turbo is slower than resvg-js here on draw plus encode (best 135.7 vs 111.0 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 442.6 | 90.3 (2.3 MB) | 532.9 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 1390.8 | 136.3 (2.3 MB) | 1527.1 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 549.7 | small 50.0 (1.7 MB); speed 6.3 (23.7 MB) | small 599.7; speed 556.0 | 54.73 | 96.751% | 99.984% | 7 | pass |
| Pigment WASM Exact | 549.4 | small 50.3 (1.7 MB); speed 6.3 (23.7 MB) | small 599.7; speed 555.8 | 54.73 | 96.751% | 99.984% | 7 | pass |
| Pigment WASM Turbo | 550.0 | small 50.2 (1.7 MB); speed 6.3 (23.7 MB) | small 600.3; speed 556.4 | 54.73 | 96.751% | 99.984% | 7 | pass (not gated) |

Pigment Fast is slower than resvg-js here on draw (549.7 vs 442.6 ms).
Pigment Fast is slower than resvg-js here on draw plus encode (best 556.0 vs 532.9 ms).
Pigment Exact is slower than resvg-js here on draw (549.4 vs 442.6 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 555.8 vs 532.9 ms).
Pigment Turbo is slower than resvg-js here on draw (550.0 vs 442.6 ms).
Pigment Turbo is slower than resvg-js here on draw plus encode (best 556.4 vs 532.9 ms).

## Noise texture

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 432.9 | 47.8 (2.5 MB) | 480.7 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 1038.2 | 68.4 (2.5 MB) | 1106.5 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 190.3 | small 22.1 (1.8 MB); speed 1.5 (5.9 MB) | small 212.4; speed 191.7 | 55.94 | 99.946% | 99.999% | 6 | pass |
| Pigment WASM Exact | 384.6 | small 21.8 (1.8 MB); speed 1.4 (5.9 MB) | small 406.4; speed 386.0 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Turbo | 191.0 | small 22.1 (1.8 MB); speed 1.5 (5.9 MB) | small 213.1; speed 192.5 | 55.94 | 99.946% | 99.999% | 6 | pass (not gated) |


### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 1853.9 | 169.5 (7.9 MB) | 2023.5 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 4305.0 | 243.1 (7.9 MB) | 4548.1 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 760.6 | small 85.9 (5.8 MB); speed 7.1 (23.7 MB) | small 846.5; speed 767.7 | 56.55 | 99.898% | 99.989% | 11 | pass |
| Pigment WASM Exact | 1558.4 | small 85.7 (6.0 MB); speed 7.1 (23.7 MB) | small 1644.1; speed 1565.5 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Turbo | 760.7 | small 85.4 (5.8 MB); speed 6.7 (23.7 MB) | small 846.1; speed 767.4 | 56.55 | 99.898% | 99.989% | 11 | pass (not gated) |


## Plain gradient

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 8.0 | 18.6 (363 KB) | 26.6 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 21.2 | 28.2 (363 KB) | 49.4 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 10.8 | small 10.6 (471 KB); speed 1.5 (5.9 MB) | small 21.3; speed 12.2 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Exact | 10.7 | small 10.5 (471 KB); speed 1.4 (5.9 MB) | small 21.2; speed 12.1 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Turbo | 10.8 | small 10.6 (471 KB); speed 1.4 (5.9 MB) | small 21.4; speed 12.2 | exact | 100.000% | 100.000% | 0 | pass (not gated) |

Pigment Fast is slower than resvg-js here on draw (10.8 vs 8.0 ms).
Pigment Exact is slower than resvg-js here on draw (10.7 vs 8.0 ms).
Pigment Turbo is slower than resvg-js here on draw (10.8 vs 8.0 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 32.8 | 70.6 (830 KB) | 103.3 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 83.7 | 106.4 (830 KB) | 190.1 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 42.1 | small 36.4 (1.0 MB); speed 6.0 (23.7 MB) | small 78.5; speed 48.0 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Exact | 42.1 | small 36.4 (1.0 MB); speed 6.0 (23.7 MB) | small 78.5; speed 48.1 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Turbo | 42.3 | small 36.4 (1.0 MB); speed 6.2 (23.7 MB) | small 78.7; speed 48.5 | exact | 100.000% | 100.000% | 0 | pass (not gated) |

Pigment Fast is slower than resvg-js here on draw (42.1 vs 32.8 ms).
Pigment Exact is slower than resvg-js here on draw (42.1 vs 32.8 ms).
Pigment Turbo is slower than resvg-js here on draw (42.3 vs 32.8 ms).

## Native Rust (a Rust copy of the scene, not comparable to the rows above)

These rows come from one run of `cargo run --release --bin nebula-bench`, which draws its own Rust copy of the nebula violet scene at 1920x1080 (not Seedwall's draw code, not the SvgCanvas SVG) and does its own warm-up and median of 9. Its fidelity is measured against Pigment native Exact on that Rust scene, not against resvg-js, so there is no bar verdict here.

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | Fidelity vs Pigment Exact |
|---|---|---|---|---|
| Pigment native Fast | 32.8 | small 9.8 (3.0 MB); speed 1.0 (5.9 MB) | small 42.6; speed 33.8 | PSNR 53.85 dB, 99.769% within 2, 100.000% within 4, max error 4 |
| Pigment native Exact | 551.0 | small 9.7 (3.0 MB); speed 1.0 (5.9 MB) | small 560.7; speed 552.0 | not measured (it is the reference) |

## Known misses

Every Pigment WASM row meets the bar, Turbo included.

## Reading the numbers

- Numbers depend on the machine. Rerun on yours before quoting them.
