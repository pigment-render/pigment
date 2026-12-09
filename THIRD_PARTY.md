# Third party code

Pigment is MIT licensed (see `LICENSE`). Some code is adapted from the projects below; their
notices are kept next to that code.

| Code | Origin | License |
|---|---|---|
| IIR Gaussian blur, `iir` in `crates/pigment-render/src/blur.rs` | Pascal Getreuer's gaussianiir (http://www.getreuer.info/home/gaussianiir), Copyright (c) 2011, Pascal Getreuer | Simplified BSD License (BSD-2-Clause); full notice in `blur.rs` |
| The same IIR blur, and the box blur radii (`create_box_gauss`) it matches | resvg, `filter/iir_blur.rs` and `filter/box_blur.rs` (https://github.com/linebender/resvg), Copyright 2020 the Resvg Authors | Apache-2.0 OR MIT |
| Anti-aliased fill of small ellipses, `crates/pigment-render/src/raster.rs` (supersampled scan conversion, fixed-point line and cubic edges, edge walk, alpha runs, cubic chopping at y extrema, lowp blending and radial-gradient evaluation) | tiny-skia 0.12.0 (`scan/path_aa.rs`, `scan/path.rs`, `edge.rs`, `edge_builder.rs`, `alpha_runs.rs`, `fixed_point.rs`, `pipeline/lowp.rs`, `pipeline/blitter.rs`, `shaders/gradient.rs`, `shaders/radial_gradient.rs`) and tiny-skia-path 0.12.0 (`path_geometry.rs`, `transform.rs`) (https://github.com/linebender/tiny-skia), Copyright (c) 2011 Google Inc., Copyright (c) 2020 Yevhenii Reizner | BSD-3-Clause; full notice in `raster.rs` |
| SVG arc to cubic Bézier conversion, `crates/pigment-render/src/arc.rs` (`SvgArc::is_straight_line`, `Arc::from_svg_arc`, `Arc::append_iter`, `sample_ellipse`, `rotate_pt`) | kurbo 0.13.1, `src/svg.rs` and `src/arc.rs` (https://github.com/linebender/kurbo), Copyright 2018 the Kurbo Authors | Apache-2.0 OR MIT |
| crc32fast stand-in, `crates/pigment-wasm/crc32fast` (patched in for crates.io `crc32fast`): its public API and doc summaries mirror crc32fast's; the code is Pigment's own | crc32fast 1.5.6 (https://github.com/srijs/rust-crc32fast), Copyright the crc32fast authors | MIT OR Apache-2.0 |
| The same stand-in's `combine` (`multiply`, and the `x^(8 * 2^i)` powers), which follows zlib's `multmodp` and `x2nmodp` | zlib, `crc32.c` (https://zlib.net), Copyright (C) 1995-2024 Jean-loup Gailly and Mark Adler | zlib License |
| SVG test fixtures, `crates/pigment-svg/tests/fixtures/` (40 files, unchanged) | resvg's test suite, `crates/resvg/tests/tests` (https://github.com/linebender/resvg), Copyright 2017 the Resvg Authors | Apache-2.0 OR MIT |
