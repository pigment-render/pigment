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
- Generated: 2026-12-08T11:16:20.171Z

## Scene sources

- Nebula scenes use Seedwall's real nebula draw() (src/generators/nebula.ts, Seedwall branch pigment-nebula).
- OG card background: bench/scenes/og-card.ts
- Noise texture: bench/scenes/noise.ts
- Plain gradient: bench/scenes/gradient.ts

## Nebula violet

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 512.3 | 43.4 (2.7 MB) | 555.7 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 1639.1 | 64.8 (2.7 MB) | 1703.8 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 66.0 | small 18.6 (3.0 MB); speed 1.5 (5.9 MB) | small 84.6; speed 67.5 | 53.73 | 99.674% | 100.000% | 5 | pass |
| Pigment WASM Exact | 682.0 | small 17.8 (3.0 MB); speed 1.3 (5.9 MB) | small 699.8; speed 683.3 | 61.66 | 99.985% | 100.000% | 4 | pass |
| Pigment WASM Turbo | 47.0 | small 17.8 (3.0 MB); speed 1.3 (5.9 MB) | small 64.8; speed 48.2 | 53.68 | 99.721% | 100.000% | 4 | pass (not gated) |

Pigment Exact is slower than resvg-js here on draw (682.0 vs 512.3 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 683.3 vs 555.7 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 2152.8 | 165.8 (9.9 MB) | 2318.6 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 6724.3 | 245.5 (9.9 MB) | 6969.8 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 281.6 | small 72.3 (11.9 MB); speed 5.7 (23.7 MB) | small 353.9; speed 287.3 | 53.96 | 99.762% | 100.000% | 5 | pass |
| Pigment WASM Exact | 2806.5 | small 73.7 (11.9 MB); speed 6.8 (23.7 MB) | small 2880.2; speed 2813.3 | 61.75 | 99.986% | 100.000% | 4 | pass |
| Pigment WASM Turbo | 225.0 | small 74.0 (11.9 MB); speed 6.1 (23.7 MB) | small 298.9; speed 231.0 | 53.96 | 99.817% | 100.000% | 4 | pass (not gated) |

Pigment Exact is slower than resvg-js here on draw (2806.5 vs 2152.8 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 2813.3 vs 2318.6 ms).

## Nebula Milky Way

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 711.6 | 48.7 (3.1 MB) | 760.3 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 2107.2 | 70.6 (3.1 MB) | 2177.7 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 100.9 | small 18.1 (3.0 MB); speed 1.4 (5.9 MB) | small 119.0; speed 102.3 | 52.12 | 99.575% | 100.000% | 4 | pass |
| Pigment WASM Exact | 923.0 | small 18.1 (3.1 MB); speed 1.3 (5.9 MB) | small 941.1; speed 924.4 | 60.18 | 99.987% | 100.000% | 3 | pass |
| Pigment WASM Turbo | 71.4 | small 18.0 (3.0 MB); speed 1.4 (5.9 MB) | small 89.4; speed 72.9 | 52.12 | 99.593% | 99.994% | 9 | pass (not gated) |

Pigment Exact is slower than resvg-js here on draw (923.0 vs 711.6 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 924.4 vs 760.3 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 3412.0 | 184.1 (11.4 MB) | 3596.1 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 8929.7 | 269.1 (11.4 MB) | 9198.7 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 465.8 | small 72.2 (12.0 MB); speed 6.6 (23.7 MB) | small 538.0; speed 472.3 | 52.38 | 99.705% | 100.000% | 5 | pass |
| Pigment WASM Exact | 3707.0 | small 74.0 (12.0 MB); speed 6.3 (23.7 MB) | small 3781.1; speed 3713.3 | 60.26 | 99.987% | 100.000% | 4 | pass |
| Pigment WASM Turbo | 359.1 | small 73.0 (12.0 MB); speed 5.8 (23.7 MB) | small 432.1; speed 364.9 | 52.39 | 99.750% | 100.000% | 5 | pass (not gated) |

Pigment Exact is slower than resvg-js here on draw (3707.0 vs 3412.0 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 3713.3 vs 3596.1 ms).

## OG card background

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 81.0 | 26.8 (911 KB) | 107.8 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 307.2 | 39.8 (911 KB) | 347.0 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 126.9 | small 15.5 (752 KB); speed 1.5 (5.9 MB) | small 142.4; speed 128.4 | 54.73 | 96.747% | 99.985% | 7 | pass |
| Pigment WASM Exact | 127.0 | small 15.6 (752 KB); speed 1.3 (5.9 MB) | small 142.6; speed 128.3 | 54.73 | 96.747% | 99.985% | 7 | pass |
| Pigment WASM Turbo | 129.7 | small 15.8 (752 KB); speed 1.3 (5.9 MB) | small 145.5; speed 131.0 | 54.73 | 96.747% | 99.985% | 7 | pass (not gated) |

Pigment Fast is slower than resvg-js here on draw (126.9 vs 81.0 ms).
Pigment Fast is slower than resvg-js here on draw plus encode (best 128.4 vs 107.8 ms).
Pigment Exact is slower than resvg-js here on draw (127.0 vs 81.0 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 128.3 vs 107.8 ms).
Pigment Turbo is slower than resvg-js here on draw (129.7 vs 81.0 ms).
Pigment Turbo is slower than resvg-js here on draw plus encode (best 131.0 vs 107.8 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 415.6 | 87.0 (2.3 MB) | 502.6 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 1343.3 | 131.8 (2.3 MB) | 1475.0 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 514.2 | small 48.0 (1.7 MB); speed 5.4 (23.7 MB) | small 562.2; speed 519.6 | 54.73 | 96.751% | 99.984% | 7 | pass |
| Pigment WASM Exact | 513.2 | small 48.1 (1.7 MB); speed 5.3 (23.7 MB) | small 561.3; speed 518.5 | 54.73 | 96.751% | 99.984% | 7 | pass |
| Pigment WASM Turbo | 513.1 | small 47.8 (1.7 MB); speed 5.3 (23.7 MB) | small 560.9; speed 518.5 | 54.73 | 96.751% | 99.984% | 7 | pass (not gated) |

Pigment Fast is slower than resvg-js here on draw (514.2 vs 415.6 ms).
Pigment Fast is slower than resvg-js here on draw plus encode (best 519.6 vs 502.6 ms).
Pigment Exact is slower than resvg-js here on draw (513.2 vs 415.6 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 518.5 vs 502.6 ms).
Pigment Turbo is slower than resvg-js here on draw (513.1 vs 415.6 ms).
Pigment Turbo is slower than resvg-js here on draw plus encode (best 518.5 vs 502.6 ms).

## Noise texture

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 416.8 | 45.9 (2.5 MB) | 462.7 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 998.9 | 66.3 (2.5 MB) | 1065.2 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 190.9 | small 21.1 (1.8 MB); speed 1.3 (5.9 MB) | small 212.0; speed 192.2 | 55.94 | 99.946% | 99.999% | 6 | pass |
| Pigment WASM Exact | 375.9 | small 21.6 (1.8 MB); speed 1.3 (5.9 MB) | small 397.5; speed 377.2 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Turbo | 193.9 | small 21.5 (1.8 MB); speed 1.4 (5.9 MB) | small 215.4; speed 195.3 | 55.94 | 99.946% | 99.999% | 6 | pass (not gated) |


### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 1821.9 | 166.0 (7.9 MB) | 1987.9 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 4128.2 | 235.2 (7.9 MB) | 4363.4 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 761.9 | small 82.9 (5.8 MB); speed 6.1 (23.7 MB) | small 844.8; speed 768.1 | 56.55 | 99.898% | 99.989% | 11 | pass |
| Pigment WASM Exact | 1497.4 | small 82.2 (6.0 MB); speed 5.5 (23.7 MB) | small 1579.6; speed 1502.9 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Turbo | 773.3 | small 82.4 (5.8 MB); speed 6.4 (23.7 MB) | small 855.6; speed 779.7 | 56.55 | 99.898% | 99.989% | 11 | pass (not gated) |


## Plain gradient

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 7.6 | 18.1 (363 KB) | 25.7 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 20.9 | 27.9 (363 KB) | 48.8 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 10.5 | small 10.2 (471 KB); speed 1.4 (5.9 MB) | small 20.7; speed 11.9 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Exact | 10.3 | small 10.3 (471 KB); speed 1.3 (5.9 MB) | small 20.6; speed 11.6 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Turbo | 10.3 | small 10.2 (471 KB); speed 1.3 (5.9 MB) | small 20.5; speed 11.6 | exact | 100.000% | 100.000% | 0 | pass (not gated) |

Pigment Fast is slower than resvg-js here on draw (10.5 vs 7.6 ms).
Pigment Exact is slower than resvg-js here on draw (10.3 vs 7.6 ms).
Pigment Turbo is slower than resvg-js here on draw (10.3 vs 7.6 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 32.8 | 69.0 (830 KB) | 101.8 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 82.2 | 103.0 (830 KB) | 185.2 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 41.1 | small 35.1 (1.0 MB); speed 5.6 (23.7 MB) | small 76.3; speed 46.8 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Exact | 41.0 | small 34.8 (1.0 MB); speed 5.4 (23.7 MB) | small 75.8; speed 46.4 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Turbo | 40.6 | small 34.7 (1.0 MB); speed 5.4 (23.7 MB) | small 75.3; speed 46.0 | exact | 100.000% | 100.000% | 0 | pass (not gated) |

Pigment Fast is slower than resvg-js here on draw (41.1 vs 32.8 ms).
Pigment Exact is slower than resvg-js here on draw (41.0 vs 32.8 ms).
Pigment Turbo is slower than resvg-js here on draw (40.6 vs 32.8 ms).

## Native Rust (a Rust copy of the scene, not comparable to the rows above)

These rows come from one run of `cargo run --release --bin nebula-bench`, which draws its own Rust copy of the nebula violet scene at 1920x1080 (not Seedwall's draw code, not the SvgCanvas SVG) and does its own warm-up and median of 9. Its fidelity is measured against Pigment native Exact on that Rust scene, not against resvg-js, so there is no bar verdict here.

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | Fidelity vs Pigment Exact |
|---|---|---|---|---|
| Pigment native Fast | 45.2 | small 9.2 (3.0 MB); speed 1.0 (5.9 MB) | small 54.4; speed 46.2 | PSNR 53.85 dB, 99.769% within 2, 100.000% within 4, max error 4 |
| Pigment native Exact | 535.3 | small 9.3 (3.0 MB); speed 1.0 (5.9 MB) | small 544.6; speed 536.3 | not measured (it is the reference) |

## Known misses

Every Pigment WASM row meets the bar, Turbo included.

## Reading the numbers

- Numbers depend on the machine. Rerun on yours before quoting them.
