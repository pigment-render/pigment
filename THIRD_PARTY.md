# Third party code

Pigment is MIT licensed (see `LICENSE`). Some code is adapted from the projects below; their
notices are kept next to that code.

| Code | Origin | License |
|---|---|---|
| IIR Gaussian blur, `iir` in `crates/pigment-render/src/blur.rs` | Pascal Getreuer's gaussianiir (http://www.getreuer.info/home/gaussianiir), Copyright (c) 2011, Pascal Getreuer | Simplified BSD License (BSD-2-Clause); full notice in `blur.rs` |
| The same IIR blur, and the box blur radii (`create_box_gauss`) it matches | resvg, `filter/iir_blur.rs` and `filter/box_blur.rs` (https://github.com/linebender/resvg), Copyright 2020 the Resvg Authors | Apache-2.0 OR MIT |
| SVG arc to cubic Bézier conversion, `crates/pigment-render/src/arc.rs` (`SvgArc::is_straight_line`, `Arc::from_svg_arc`, `Arc::append_iter`, `sample_ellipse`, `rotate_pt`) | kurbo 0.13.1, `src/svg.rs` and `src/arc.rs` (https://github.com/linebender/kurbo), Copyright 2018 the Kurbo Authors | Apache-2.0 OR MIT |
