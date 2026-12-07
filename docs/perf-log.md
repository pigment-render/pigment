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
- Both builds run the same `wasm-opt -O3` step when binaryen is installed. It is not installed on this machine, so every round so far was measured without wasm-opt, on both builds alike.

## Rounds

Per stage times are in ms.

| Round | Change | Per stage ms | Total ms | PSNR dB | Within ±2 % | Within ±4 % | Max error | PNG bytes |
|---|---|---|---|---|---|---|---|---|
| 0 | Baseline: HEAD 36dff75 plus the profile spans (compiled out of production) | build (JS) 0.99, other 1.86, decode 0.06, setup 0.04, fill 13.59, stars 4.01, group 0.97, mask 6.94, noise 6.63, blur 5.09, composite 26.25, grain 9.60, encode 8.35, boundary 0.35 | 84.64 | 52.85 | 99.173 | 100.000 | 5 | 7962329 |
| 1 | Owned PNG writer for "speed": stored deflate blocks of whole rows (11 rows per block at 1080p RGB), filter 0, folding CRC-32, simd128 Adler-32 and RGBA to RGB pack; `fdeflate` dropped as a direct dependency | build (JS) 1.02, other 1.91, decode 0.06, setup 0.04, fill 14.09, stars 4.04, group 0.99, mask 7.01, noise 6.66, blur 5.16, composite 26.69, grain 9.74, encode 0.27, adler32 0.36, crc32 0.30, boundary 0.21 | 77.50 | 52.85 | 99.173 | 100.000 | 5 | 6222438 |

Notes per round:

- Round 0: "encode" was the whole of fdeflate's fast mode (8.35 ms); later rounds split it into row packing and headers ("encode"), "adler32" and "crc32". The PNG was 7,962,329 bytes: fdeflate's fast mode expands the noisy image.
- Round 1: encode 8.35 to 0.93 ms in WASM (pack 0.27, Adler-32 0.36, CRC-32 0.30), and the file 22% smaller (6,222,438 bytes, the exact size the stored layout predicts). `encodePng(..., "speed")` on its own, with the copy of the RGBA in and the PNG out: 1.41 ms (was 9.0 ms in docs/benchmark.md). Native `nebula-bench`: Speed 5.3 to 1.0 ms; Fast draw + Speed 50.6 ms, Fast draw + Small 58.5 ms (gate 60). Pixels and fidelity unchanged. WASM gzip 236,464 to 224,160 bytes. The biggest costs now: composite 26.7, fill 14.1 (sky, background, core), grain 9.7, mask 7.0, noise 6.7, blur 5.2.

## Open decisions

- Whether "small" also moves off `png` (and through it `fdeflate`) to an owned compressor. Open; a later round decides. Since round 1, `png` is used only by "small" (and by tests to decode), and `fdeflate` is no longer a direct dependency: it comes in only through `png`.
