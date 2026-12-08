# Performance log (Task 11)

Target: nebula violet at 1920x1080 through Pigment WASM Fast, drawn and encoded as PNG with `encode: "speed"`, in at most 5.0 ms (median of 9 after 2 warm-ups), with the fidelity bar intact (PSNR at least 45 dB, at least 95% of pixels within 2, at least 99.5% within 4, none more than 16 off, against resvg-js on the same SvgCanvas SVG).

How to measure:

```
bash scripts/build-wasm.sh            # production build (the total and the gate)
bash scripts/build-wasm.sh --profile  # profile build (the per-stage table)
(cd packages/render && npm run build)
node bench/perf.mjs --gate            # exits 0 only when the total is at most 5.0 ms and the bar holds
```

- Total: building the command buffer in JS (PigmentCanvas) plus one `renderPng` call (decode, draw, encode, copy out) on the production build.
- Per stage: the `profile` cargo feature times exclusive spans (`crates/pigment-render/src/profile.rs`). "fill" and "stars" are top-level paths split by device box size (under 128 x 128 pixels counts as stars). "group" is Fast's coarse groups (the haze), "mask" the noise layers' shape mask, "noise" the turbulence and its colour matrix, "blur" every blur, "composite" upsampling and merging grid layers onto the canvas. "boundary" is the call's wall time outside every span (glue and the copy of the PNG out to JS). The profile build is a little slower than production, so the stages add up to slightly more than the total.
- Machine: Apple M4, Node 22.20.0, rustc 1.100.1, wasm32 with simd128.
- Both builds run the same `wasm-opt -O3` step when binaryen is installed. Rounds 0 and 1 were measured without wasm-opt. From round 1w on, binaryen (wasm-opt version 134) is installed and every number in this log uses wasm-opt on both builds.

## Rounds

Per stage times are in ms.

| Round | Change | Per stage ms | Total ms | PSNR dB | Within ±2 % | Within ±4 % | Max error | PNG bytes |
|---|---|---|---|---|---|---|---|---|
| 0 | Baseline: HEAD 36dff75 plus the profile spans (compiled out of production) | build (JS) 0.99, other 1.86, decode 0.06, setup 0.04, fill 13.59, stars 4.01, group 0.97, mask 6.94, noise 6.63, blur 5.09, composite 26.25, grain 9.60, encode 8.35, boundary 0.35 | 84.64 | 52.85 | 99.173 | 100.000 | 5 | 7962329 |
| 1 | Owned PNG writer for "speed": stored deflate blocks of whole rows (11 rows per block at 1080p RGB), filter 0, folding CRC-32, simd128 Adler-32 and RGBA to RGB pack; `fdeflate` dropped as a direct dependency | build (JS) 1.02, other 1.91, decode 0.06, setup 0.04, fill 14.09, stars 4.04, group 0.99, mask 7.01, noise 6.66, blur 5.16, composite 26.69, grain 9.74, encode 0.27, adler32 0.36, crc32 0.30, boundary 0.21 | 77.50 | 52.85 | 99.173 | 100.000 | 5 | 6222438 |
| 1w | Baseline again with wasm-opt: HEAD 6e8f9d6 (round 1 plus checksum and profile-build tidying), both builds through `wasm-opt -O3` | build (JS) 1.05, other 1.71, decode 0.06, setup 0.04, fill 13.22, stars 3.93, group 1.02, mask 6.84, noise 6.46, blur 5.09, composite 26.44, grain 9.52, encode 0.26, adler32 0.35, crc32 0.30, boundary 0.22 | 75.66 | 52.85 | 99.173 | 100.000 | 5 | 6222438 |
| 3 | Coarse frame (ruling R27): the leading smooth ops composited once on 2x2 cells, then one fused final pass per row (sharpen 0.115, bilinear (3,1)/4, small ops per band, SIMD grain, rows straight into the speed PNG writer); composite copies identity taps and merges four channels at once | build (JS) 0.96, other 1.67, decode 0.06, setup 0.02, fill 3.37, stars 3.56, group 0.96, mask 6.62, noise 6.17, blur 4.75, composite 6.30, grain 2.86, upsample 2.76, encode 0.26, adler32 0.34, crc32 0.28, boundary 0.21 | 40.82 | 52.55 | 98.957 | 100.000 | 6 | 6222438 |

Notes per round:

- Round 0: "encode" was the whole of fdeflate's fast mode (8.35 ms); later rounds split it into row packing and headers ("encode"), "adler32" and "crc32". The PNG was 7,962,329 bytes: fdeflate's fast mode expands the noisy image.
- Round 1: encode 8.35 to 0.93 ms in WASM (pack 0.27, Adler-32 0.36, CRC-32 0.30), and the file 22% smaller (6,222,438 bytes, the exact size the stored layout predicts). `encodePng(..., "speed")` on its own, with the copy of the RGBA in and the PNG out: 1.41 ms (was 9.0 ms in docs/benchmark.md). Native `nebula-bench`: Speed 5.3 to 1.0 ms; Fast draw + Speed 50.6 ms, Fast draw + Small 58.5 ms (gate 60). Pixels and fidelity unchanged. WASM gzip 236,464 to 224,160 bytes. The biggest costs now: composite 26.7, fill 14.1 (sky, background, core), grain 9.7, mask 7.0, noise 6.7, blur 5.2.

- Round 1w: the same code as round 1 (HEAD 6e8f9d6), measured again with wasm-opt so later rounds compare like with like. 77.50 to 75.66 ms from wasm-opt alone. WASM gzip 210,050 bytes.
- Round 3 (with wasm-opt): 75.66 to 40.82 ms (repeat runs 40.8 to 41.0; one run under machine load read 86 ms and is not used). fill 13.2 to 3.4, composite 26.4 to 6.3, grain 9.5 to 2.9, plus the new "upsample" stage 2.8. Short of the round's target of about 30 ms: what is left is mostly mask 6.6, noise 6.2, blur 4.8 and stars 3.6, which belong to later rounds. Fidelity 52.55 dB, 98.957%, 100%, max 6 (bar holds). WASM gzip 223,392 bytes (limit 256,000). Native `nebula-bench`: Fast draw plus Speed 32.4 ms, plus Small 40.3 ms. Today's path (coarse off) and Exact are byte-identical to HEAD 6e8f9d6 on the nebula at 480x270, 1920x1080, 1179x2556 and 3840x2160. Ruling R24's dense corner is unchanged (it stays on today's path): whole 52.81 dB, 97.500%, 99.995%, max 5; drawn region 48.76 dB, 93.648% within 2, 99.986% within 4, max 5. Over the benchmark, the gradient scene in Fast moves from exact to 64.6 dB, max 1 (it is now drawn on cells), and milky way 1080p Fast reads 50.37 dB, 98.128%, 99.992%, max 10 (was 50.60, 98.547%, 100%, max 5); both meet the bar.

## Coarse frame: what goes on cells (round 3)

In Fast, `crate::coarse` splits the op list into a prefix drawn on a step-2 cell grid and a suffix drawn per band at full resolution. The prefix is the longest run of leading ops that are smooth:

- a solid fill that covers the canvas;
- a gentle gradient fill (pad spread, focal point at the centre, stops whose slope changes are small at a 2 px step) that covers the canvas or fades out inside its ellipse;
- a blurred group on Fast's grid with a blur of at least 12 px (fix round 3) whose region does not cut its content (no region, a blur of 40 or more, content a grid step short of each side, or the side three blurs past the canvas);
- a plain group whose region is absent or covers the canvas, with smooth children and mask;
- (round 3 only, withdrawn in fix round 2) sRGB noise layers with no exact (step 1) layer, not too narrow, whose region either holds the content plus three blurs, sits exactly on the canvas edge, or lies past it by the blur's margin. Since fix round 2 noise layers never go to the cells (see below).

A prefix with nothing blurred in it (fills alone) is not worth the cells and runs the old way (fix round 1). Strokes, grain and external images are never smooth.

Fix round 3 made the cells float (premultiplied RGBA, f32): tiny-skia's fills and layer composites draw into an 8-bit scratch that is flushed onto the float cells in order, Fast's grid layers merge onto them in f32, and the final pass rounds once. That halved the loss against today's path (the reviewer's 480 group cases: 10 misses on 8-bit cells, 2 on float), and a Catmull-Rom final pass on the float cells measured no better than sharpen plus bilinear, so the rest is the second resampling (grid to cells, cells to pixels).

The limits were then read from `crates/pigment-render/tests/coarse_rule.rs` (1,474 cases against resvg, blurs 2 to 24, each with and without a background): thresholded noise (eight colour matrices including multi-channel ones and gain 4, two cuts, layer and op opacities, base frequencies 0.003 to 0.04), a nebula-like op (fractal and turbulence sources, four layers), and blurred groups (opaque and translucent bars in three colours at group opacities 0.5 to 1, a gradient with an ellipse and bars, colour matrices on the group, noise inside it, linearRGB, a soft mask over it, a nested blurred group). The test requires that wherever today's path meets the bar the cells meet it too, with no slack, and lose at most 3 levels of max error and 1.5 dB; and that content kept off the cells comes out byte for byte as today. Blurred groups pass from 12 px (every content at 12, 16 and 24; at 6 to 8 some miss by a few tenths of a point within 2 levels, and masked content loses up to 1.9 dB). Noise layers pass at no measured limit (a two-channel gain-2 layer at 16 px reads 94.990% within 2 against today's 95.026%; gain 4, the nebula's, fails up to 5 px), so they stay at full resolution, and the nebula's gas and everything drawn after it run the old way. 96 of the 1,474 cases go to the cells.

## Open decisions

- Whether "small" also moves off `png` (and through it `fdeflate`) to an owned compressor. Open; a later round decides. Since round 1, `png` is used only by "small" (and by tests to decode), and `fdeflate` is no longer a direct dependency: it comes in only through `png`.
