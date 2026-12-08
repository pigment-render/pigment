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
- Generated: 2026-12-08T09:45:25.672Z

## Scene sources

- Nebula scenes use Seedwall's real nebula draw() (src/generators/nebula.ts, Seedwall branch pigment-nebula).
- OG card background: bench/scenes/og-card.ts
- Noise texture: bench/scenes/noise.ts
- Plain gradient: bench/scenes/gradient.ts

## Nebula violet

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 516.9 | 43.1 (2.7 MB) | 560.0 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 1635.5 | 64.4 (2.7 MB) | 1699.9 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 62.9 | small 17.9 (3.0 MB); speed 1.5 (5.9 MB) | small 80.8; speed 64.3 | 52.77 | 99.157% | 100.000% | 5 | pass |
| Pigment WASM Exact | 675.4 | small 17.7 (3.0 MB); speed 1.3 (5.9 MB) | small 693.1; speed 676.7 | 61.66 | 99.985% | 100.000% | 4 | pass |
| Pigment WASM Turbo | 46.7 | small 17.9 (3.0 MB); speed 1.4 (5.9 MB) | small 64.6; speed 48.1 | 52.76 | 99.164% | 100.000% | 5 | pass (not gated) |

Pigment Exact is slower than resvg-js here on draw (675.4 vs 516.9 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 676.7 vs 560.0 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 2124.5 | 164.6 (9.9 MB) | 2289.1 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 6642.6 | 243.4 (9.9 MB) | 6886.0 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 271.1 | small 71.6 (11.9 MB); speed 6.0 (23.7 MB) | small 342.7; speed 277.1 | 53.05 | 99.434% | 100.000% | 5 | pass |
| Pigment WASM Exact | 2721.6 | small 71.2 (11.9 MB); speed 5.3 (23.7 MB) | small 2792.8; speed 2727.0 | 61.75 | 99.986% | 100.000% | 4 | pass |
| Pigment WASM Turbo | 215.1 | small 71.3 (11.9 MB); speed 5.3 (23.7 MB) | small 286.4; speed 220.4 | 53.07 | 99.451% | 100.000% | 5 | pass (not gated) |

Pigment Exact is slower than resvg-js here on draw (2721.6 vs 2124.5 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 2727.0 vs 2289.1 ms).

## Nebula Milky Way

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 691.2 | 47.5 (3.1 MB) | 738.7 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 2077.9 | 69.8 (3.1 MB) | 2147.7 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 95.6 | small 17.7 (3.0 MB); speed 1.3 (5.9 MB) | small 113.3; speed 96.9 | 50.57 | 98.511% | 99.999% | 5 | pass |
| Pigment WASM Exact | 906.2 | small 17.5 (3.1 MB); speed 1.3 (5.9 MB) | small 923.7; speed 907.5 | 60.18 | 99.987% | 100.000% | 3 | pass |
| Pigment WASM Turbo | 69.5 | small 17.7 (3.0 MB); speed 1.3 (5.9 MB) | small 87.2; speed 70.8 | 50.57 | 98.522% | 99.992% | 10 | pass (not gated) |

Pigment Exact is slower than resvg-js here on draw (906.2 vs 691.2 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 907.5 vs 738.7 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 3313.7 | 182.6 (11.4 MB) | 3496.3 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 8887.3 | 267.3 (11.4 MB) | 9154.6 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 447.2 | small 72.0 (12.0 MB); speed 5.5 (23.7 MB) | small 519.2; speed 452.6 | 50.90 | 99.026% | 100.000% | 6 | pass |
| Pigment WASM Exact | 3670.9 | small 71.6 (12.0 MB); speed 5.4 (23.7 MB) | small 3742.5; speed 3676.2 | 60.26 | 99.987% | 100.000% | 4 | pass |
| Pigment WASM Turbo | 348.8 | small 71.9 (12.0 MB); speed 5.5 (23.7 MB) | small 420.8; speed 354.3 | 50.91 | 99.045% | 99.999% | 6 | pass (not gated) |

Pigment Exact is slower than resvg-js here on draw (3670.9 vs 3313.7 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 3676.2 vs 3496.3 ms).

## OG card background

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 78.9 | 26.3 (911 KB) | 105.2 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 301.6 | 39.7 (911 KB) | 341.2 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 126.6 | small 15.4 (752 KB); speed 1.3 (5.9 MB) | small 142.0; speed 127.9 | 54.73 | 96.747% | 99.985% | 7 | pass |
| Pigment WASM Exact | 127.5 | small 15.4 (752 KB); speed 1.3 (5.9 MB) | small 143.0; speed 128.8 | 54.73 | 96.747% | 99.985% | 7 | pass |
| Pigment WASM Turbo | 127.2 | small 15.4 (752 KB); speed 1.3 (5.9 MB) | small 142.6; speed 128.5 | 54.73 | 96.747% | 99.985% | 7 | pass (not gated) |

Pigment Fast is slower than resvg-js here on draw (126.6 vs 78.9 ms).
Pigment Fast is slower than resvg-js here on draw plus encode (best 127.9 vs 105.2 ms).
Pigment Exact is slower than resvg-js here on draw (127.5 vs 78.9 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 128.8 vs 105.2 ms).
Pigment Turbo is slower than resvg-js here on draw (127.2 vs 78.9 ms).
Pigment Turbo is slower than resvg-js here on draw plus encode (best 128.5 vs 105.2 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 417.4 | 86.9 (2.3 MB) | 504.3 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 1329.2 | 132.2 (2.3 MB) | 1461.4 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 518.3 | small 47.8 (1.7 MB); speed 5.4 (23.7 MB) | small 566.1; speed 523.7 | 54.73 | 96.751% | 99.984% | 7 | pass |
| Pigment WASM Exact | 517.3 | small 47.7 (1.7 MB); speed 5.4 (23.7 MB) | small 565.0; speed 522.7 | 54.73 | 96.751% | 99.984% | 7 | pass |
| Pigment WASM Turbo | 518.7 | small 47.7 (1.7 MB); speed 5.4 (23.7 MB) | small 566.3; speed 524.1 | 54.73 | 96.751% | 99.984% | 7 | pass (not gated) |

Pigment Fast is slower than resvg-js here on draw (518.3 vs 417.4 ms).
Pigment Fast is slower than resvg-js here on draw plus encode (best 523.7 vs 504.3 ms).
Pigment Exact is slower than resvg-js here on draw (517.3 vs 417.4 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 522.7 vs 504.3 ms).
Pigment Turbo is slower than resvg-js here on draw (518.7 vs 417.4 ms).
Pigment Turbo is slower than resvg-js here on draw plus encode (best 524.1 vs 504.3 ms).

## Noise texture

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 415.0 | 46.1 (2.5 MB) | 461.1 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 997.9 | 66.2 (2.5 MB) | 1064.1 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 190.8 | small 21.0 (1.8 MB); speed 1.3 (5.9 MB) | small 211.8; speed 192.1 | 55.80 | 99.948% | 99.999% | 6 | pass |
| Pigment WASM Exact | 369.0 | small 20.8 (1.8 MB); speed 1.3 (5.9 MB) | small 389.7; speed 370.3 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Turbo | 191.1 | small 21.0 (1.8 MB); speed 1.3 (5.9 MB) | small 212.1; speed 192.4 | 55.80 | 99.948% | 99.999% | 6 | pass (not gated) |


### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 1769.1 | 163.5 (7.9 MB) | 1932.5 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 4109.4 | 234.8 (7.9 MB) | 4344.2 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 805.4 | small 82.2 (5.8 MB); speed 5.5 (23.7 MB) | small 887.6; speed 810.9 | 56.34 | 99.899% | 99.989% | 11 | pass |
| Pigment WASM Exact | 1504.9 | small 82.3 (6.0 MB); speed 5.4 (23.7 MB) | small 1587.2; speed 1510.3 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Turbo | 766.0 | small 82.2 (5.8 MB); speed 5.6 (23.7 MB) | small 848.2; speed 771.6 | 56.34 | 99.899% | 99.989% | 11 | pass (not gated) |


## Plain gradient

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 7.5 | 17.9 (363 KB) | 25.4 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 21.1 | 27.5 (363 KB) | 48.6 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 10.1 | small 10.1 (471 KB); speed 1.4 (5.9 MB) | small 20.2; speed 11.5 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Exact | 10.4 | small 10.3 (471 KB); speed 1.4 (5.9 MB) | small 20.7; speed 11.8 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Turbo | 10.3 | small 10.1 (471 KB); speed 1.3 (5.9 MB) | small 20.4; speed 11.6 | exact | 100.000% | 100.000% | 0 | pass (not gated) |

Pigment Fast is slower than resvg-js here on draw (10.1 vs 7.5 ms).
Pigment Exact is slower than resvg-js here on draw (10.4 vs 7.5 ms).
Pigment Turbo is slower than resvg-js here on draw (10.3 vs 7.5 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 30.6 | 68.5 (830 KB) | 99.0 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 83.3 | 103.6 (830 KB) | 186.8 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 40.6 | small 34.4 (1.0 MB); speed 5.4 (23.7 MB) | small 75.0; speed 46.0 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Exact | 40.5 | small 34.5 (1.0 MB); speed 5.4 (23.7 MB) | small 74.9; speed 45.9 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Turbo | 40.5 | small 34.8 (1.0 MB); speed 5.9 (23.7 MB) | small 75.3; speed 46.4 | exact | 100.000% | 100.000% | 0 | pass (not gated) |

Pigment Fast is slower than resvg-js here on draw (40.6 vs 30.6 ms).
Pigment Exact is slower than resvg-js here on draw (40.5 vs 30.6 ms).
Pigment Turbo is slower than resvg-js here on draw (40.5 vs 30.6 ms).

## Native Rust (a Rust copy of the scene, not comparable to the rows above)

These rows come from one run of `cargo run --release --bin nebula-bench`, which draws its own Rust copy of the nebula violet scene at 1920x1080 (not Seedwall's draw code, not the SvgCanvas SVG) and does its own warm-up and median of 9. Its fidelity is measured against Pigment native Exact on that Rust scene, not against resvg-js, so there is no bar verdict here.

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | Fidelity vs Pigment Exact |
|---|---|---|---|---|
| Pigment native Fast | 43.7 | small 9.3 (3.0 MB); speed 1.0 (5.9 MB) | small 53.0; speed 44.7 | PSNR 52.61 dB, 99.118% within 2, 100.000% within 4, max error 5 |
| Pigment native Exact | 522.7 | small 9.1 (3.0 MB); speed 1.0 (5.9 MB) | small 531.8; speed 523.7 | not measured (it is the reference) |

## Known misses

Every Pigment WASM row meets the bar, Turbo included.

## Reading the numbers

- Numbers depend on the machine. Rerun on yours before quoting them.
