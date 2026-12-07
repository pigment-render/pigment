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

## Rounds

Per stage times are in ms.

| Round | Change | Per stage ms | Total ms | PSNR dB | Within ±2 % | Within ±4 % | Max error | PNG bytes |
|---|---|---|---|---|---|---|---|---|
| 0 | Baseline: HEAD 36dff75 plus the profile spans (compiled out of production) | build (JS) 0.99, other 1.86, decode 0.06, setup 0.04, fill 13.59, stars 4.01, group 0.97, mask 6.94, noise 6.63, blur 5.09, composite 26.25, grain 9.60, encode 8.35, boundary 0.35 | 84.64 | 52.85 | 99.173 | 100.000 | 5 | 7962329 |

## Open decisions

- Whether "small" also moves off `png` and `fdeflate` to an owned compressor. Open; a later round decides.
