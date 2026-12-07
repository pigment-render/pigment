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
- Fidelity: every engine is compared with resvg-js (native) on the same scene's `SvgCanvas` SVG, over every pixel and channel. The bar is PSNR at least 45 dB, at least 95% of pixels within 2 levels, at least 99.5% within 4 levels, and no pixel off by more than 16. Pigment WASM Fast and Exact must meet all four; rows that miss are marked fail and listed under Fidelity misses. resvg-wasm is shown for context. PSNR is computed over all four RGBA channels; these scenes are opaque, so alpha is always 255 (the same as the test helper in packages/render/test/helpers.ts).
- Pigment encodes two ways. "small" compresses harder, "speed" encodes faster and writes a much larger file. Both sizes are shown so the trade is visible. Pigment writes an RGB PNG for these opaque images; resvg writes RGBA.
- Fast mode may compute blurred content on a coarser grid. It is meant to stay inside the fidelity bar; rows that miss it are marked fail and listed below. Exact is the reference path.
- sharp from SVG is not included: it rasterises with librsvg, a different reference, and a planning review judged adding it premature.

## Machine

- CPU: Apple M4 (10 cores)
- OS: darwin 27.2.0 arm64
- Node: v22.20.0
- Rust: rustc 1.100.1 (20ddd0171 2026-11-25)
- Versions: @pigment/render 0.0.0, pigment-render crate 0.1.0, @resvg/resvg-js 2.6.2, @resvg/resvg-wasm 2.6.2
- Generated: 2026-12-07T19:20:14.178Z

## Scene sources

- Nebula scenes use Seedwall's real nebula draw() (src/generators/nebula.ts, Seedwall branch pigment-nebula).
- OG card background: bench/scenes/og-card.ts
- Noise texture: bench/scenes/noise.ts
- Plain gradient: bench/scenes/gradient.ts

## Nebula violet

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 494.5 | 42.2 (2.7 MB) | 536.7 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 1608.9 | 64.0 (2.7 MB) | 1672.9 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 77.4 | small 18.0 (3.0 MB); speed 8.9 (7.6 MB) | small 95.4; speed 86.2 | 52.84 | 99.158% | 99.999% | 6 | pass |
| Pigment WASM Exact | 673.8 | small 18.0 (3.0 MB); speed 9.1 (7.6 MB) | small 691.7; speed 682.8 | 61.66 | 99.985% | 100.000% | 4 | pass |

Pigment Exact is slower than resvg-js here on draw (673.8 vs 494.5 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 682.8 vs 536.7 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 2272.8 | 172.0 (9.9 MB) | 2444.7 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 7006.5 | 277.3 (9.9 MB) | 7283.8 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 342.3 | small 72.5 (11.9 MB); speed 35.1 (30.4 MB) | small 414.8; speed 377.5 | 53.09 | 99.425% | 99.999% | 7 | pass |
| Pigment WASM Exact | 2812.1 | small 72.5 (11.9 MB); speed 36.3 (30.3 MB) | small 2884.6; speed 2848.4 | 61.75 | 99.986% | 100.000% | 4 | pass |

Pigment Exact is slower than resvg-js here on draw (2812.1 vs 2272.8 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 2848.4 vs 2444.7 ms).

## Nebula Milky Way

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 706.5 | 47.6 (3.1 MB) | 754.1 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 2083.7 | 69.9 (3.1 MB) | 2153.6 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 109.3 | small 18.2 (3.0 MB); speed 9.0 (8.2 MB) | small 127.5; speed 118.3 | 50.58 | 98.513% | 99.995% | 8 | pass |
| Pigment WASM Exact | 925.8 | small 17.9 (3.1 MB); speed 8.8 (8.2 MB) | small 943.8; speed 934.6 | 60.18 | 99.987% | 100.000% | 3 | pass |

Pigment Exact is slower than resvg-js here on draw (925.8 vs 706.5 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 934.6 vs 754.1 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 3406.0 | 182.4 (11.4 MB) | 3588.4 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 8998.5 | 266.6 (11.4 MB) | 9265.1 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 493.0 | small 72.3 (12.0 MB); speed 36.6 (32.9 MB) | small 565.4; speed 529.7 | 50.90 | 99.017% | 99.993% | 11 | pass |
| Pigment WASM Exact | 3681.6 | small 72.4 (12.0 MB); speed 36.6 (32.9 MB) | small 3754.0; speed 3718.3 | 60.26 | 99.987% | 100.000% | 4 | pass |

Pigment Exact is slower than resvg-js here on draw (3681.6 vs 3406.0 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 3718.3 vs 3588.4 ms).

## OG card background

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 79.0 | 26.2 (911 KB) | 105.2 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 303.5 | 39.5 (911 KB) | 343.0 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 126.5 | small 15.3 (752 KB); speed 8.5 (8.3 MB) | small 141.8; speed 135.0 | 54.73 | 96.747% | 99.985% | 7 | pass |
| Pigment WASM Exact | 125.6 | small 15.3 (752 KB); speed 8.4 (8.3 MB) | small 140.9; speed 134.1 | 54.73 | 96.747% | 99.985% | 7 | pass |

Pigment Fast is slower than resvg-js here on draw (126.5 vs 79.0 ms).
Pigment Fast is slower than resvg-js here on draw plus encode (best 135.0 vs 105.2 ms).
Pigment Exact is slower than resvg-js here on draw (125.6 vs 79.0 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 134.1 vs 105.2 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 418.1 | 86.6 (2.3 MB) | 504.7 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 1335.8 | 131.7 (2.3 MB) | 1467.5 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 508.6 | small 47.2 (1.7 MB); speed 34.7 (33.2 MB) | small 555.8; speed 543.3 | 54.73 | 96.751% | 99.984% | 7 | pass |
| Pigment WASM Exact | 512.0 | small 47.4 (1.7 MB); speed 33.6 (33.2 MB) | small 559.5; speed 545.6 | 54.73 | 96.751% | 99.984% | 7 | pass |

Pigment Fast is slower than resvg-js here on draw (508.6 vs 418.1 ms).
Pigment Fast is slower than resvg-js here on draw plus encode (best 543.3 vs 504.7 ms).
Pigment Exact is slower than resvg-js here on draw (512.0 vs 418.1 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 545.6 vs 504.7 ms).

## Noise texture

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 414.3 | 46.0 (2.5 MB) | 460.3 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 993.6 | 65.9 (2.5 MB) | 1059.5 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 194.5 | small 21.2 (1.8 MB); speed 9.1 (8.5 MB) | small 215.6; speed 203.6 | 55.77 | 99.932% | 99.995% | 11 | pass |
| Pigment WASM Exact | 367.4 | small 20.9 (1.8 MB); speed 9.4 (8.5 MB) | small 388.3; speed 376.7 | exact | 100.000% | 100.000% | 0 | pass |


### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 1768.7 | 163.1 (7.9 MB) | 1931.7 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 4116.2 | 235.1 (7.9 MB) | 4351.3 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 778.0 | small 81.4 (5.8 MB); speed 36.6 (33.8 MB) | small 859.4; speed 814.7 | 56.29 | 99.885% | 99.979% | 23 | fail |
| Pigment WASM Exact | 1482.9 | small 81.8 (6.0 MB); speed 36.1 (33.8 MB) | small 1564.7; speed 1519.0 | exact | 100.000% | 100.000% | 0 | pass |


## Plain gradient

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 7.5 | 17.7 (363 KB) | 25.2 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 20.5 | 27.2 (363 KB) | 47.7 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 10.4 | small 10.1 (471 KB); speed 8.5 (8.7 MB) | small 20.5; speed 18.9 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Exact | 10.3 | small 10.0 (471 KB); speed 8.5 (8.7 MB) | small 20.3; speed 18.8 | exact | 100.000% | 100.000% | 0 | pass |

Pigment Fast is slower than resvg-js here on draw (10.4 vs 7.5 ms).
Pigment Exact is slower than resvg-js here on draw (10.3 vs 7.5 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 30.9 | 67.6 (830 KB) | 98.5 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 85.0 | 102.8 (830 KB) | 187.9 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 41.4 | small 34.5 (1.0 MB); speed 35.2 (34.9 MB) | small 75.9; speed 76.6 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Exact | 41.2 | small 34.5 (1.0 MB); speed 33.8 (34.9 MB) | small 75.7; speed 74.9 | exact | 100.000% | 100.000% | 0 | pass |

Pigment Fast is slower than resvg-js here on draw (41.4 vs 30.9 ms).
Pigment Exact is slower than resvg-js here on draw (41.2 vs 30.9 ms).

## Native Rust (a Rust copy of the scene, not comparable to the rows above)

These rows come from one run of `cargo run --release --bin nebula-bench`, which draws its own Rust copy of the nebula violet scene at 1920x1080 (not Seedwall's draw code, not the SvgCanvas SVG) and does its own warm-up and median of 9. Its fidelity is measured against Pigment native Exact on that Rust scene, not against resvg-js, so there is no bar verdict here.

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | Fidelity vs Pigment Exact |
|---|---|---|---|---|
| Pigment native Fast | 49.1 | small 8.9 (3.0 MB); speed 5.3 (7.6 MB) | small 58.0; speed 54.4 | PSNR 52.68 dB, 99.119% within 2, 99.999% within 4, max error 5 |
| Pigment native Exact | 512.8 | small 8.9 (3.0 MB); speed 6.2 (7.6 MB) | small 521.7; speed 519.0 | not measured (it is the reference) |

## Known misses

Pigment WASM rows that miss the bar. The native table has no verdicts, so it is not part of this list.

- Pigment WASM Fast, noise 4K: PSNR 56.29 dB, 99.885% within 2, 99.979% within 4, max error 23 (the limit is 16). This row is marked fail in its table.

## Reading the numbers

- Numbers depend on the machine. Rerun on yours before quoting them.
