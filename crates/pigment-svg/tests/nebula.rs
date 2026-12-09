//! A generated wallpaper shaped like Seedwall's nebula (blurred haze, a turbulence gas filter
//! of colour-matrix layers composited with the shape and blurred, a starfield of small circles,
//! and a grain pattern tile): it must convert with no warnings, use Pigment's noise layers and
//! grain ops, and meet the bar against resvg.

mod common;

use pigment_render::cmd::{self, Op};

/// A small deterministic generator (an LCG), so the scene is the same on every run.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// The scene at `w` x `h` with `stars` small circles.
fn nebula(w: u32, h: u32, stars: usize) -> String {
    let mut r = Lcg(7);
    let (wf, hf) = (f64::from(w), f64::from(h));
    let mut blobs = String::new();
    for i in 0..12 {
        let t = f64::from(i) / 11.0;
        let (x, y) = (wf * (0.15 + 0.7 * t), hf * (0.35 + 0.3 * r.next()));
        let (rx, ry) = (wf * (0.08 + 0.06 * r.next()), hf * (0.1 + 0.08 * r.next()));
        let a = r.next() * 180.0;
        blobs.push_str(&format!(
            r#"<ellipse cx="{x:.2}" cy="{y:.2}" rx="{rx:.2}" ry="{ry:.2}" transform="rotate({a:.1} {x:.2} {y:.2})" fill="url(#blob)"/>"#
        ));
    }
    let haze = blobs.replace(
        r#"fill="url(#blob)""#,
        r##"fill="#5b3fd1" fill-opacity="0.5""##,
    );
    let layer = |src: &str, m: &str, k1: f64, blur: f64, name: &str| {
        format!(
            r#"<feColorMatrix in="{src}" type="matrix" values="{m}"/><feComposite in2="SourceGraphic" operator="arithmetic" k1="{k1}"/><feGaussianBlur stdDeviation="{blur}" result="{name}"/>"#
        )
    };
    let gas = format!(
        r#"<filter id="gas" filterUnits="userSpaceOnUse" x="0" y="0" width="{w}" height="{h}" color-interpolation-filters="sRGB"><feTurbulence type="fractalNoise" baseFrequency="0.012" numOctaves="2" seed="11" result="soft"/><feTurbulence type="turbulence" baseFrequency="0.02" numOctaves="3" seed="5" result="fil"/>{}{}{}<feMerge><feMergeNode in="l0"/><feMergeNode in="l1"/><feMergeNode in="l2"/></feMerge></filter>"#,
        layer(
            "soft",
            "0 0 0 0 0.42 0 0 0 0 0.17 0 0 0 0 0.85 2.4 0 0 0 -0.77",
            0.87,
            2.5,
            "l0"
        ),
        layer(
            "soft",
            "0 0 0 0 0.25 0 0 0 0 0.55 0 0 0 0 1 0 3 0 0 -1.17",
            0.8,
            2.5,
            "l1"
        ),
        layer(
            "fil",
            "0 0 0 0 0.88 0 0 0 0 0.27 0 0 0 0 0.61 -3.2 0 0 0 1.4",
            0.6,
            1.0,
            "l2"
        ),
    );
    let mut dots = String::new();
    for _ in 0..stars {
        let (x, y) = (r.next() * wf, r.next() * hf);
        let rad = 0.3 + 1.2 * r.next().powi(6);
        let op = 0.2 + 0.6 * r.next();
        dots.push_str(&format!(
            r##"<circle cx="{x:.2}" cy="{y:.2}" r="{rad:.2}" fill="#e8f6ff" opacity="{op:.2}"/>"##
        ));
    }
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}"><defs><radialGradient id="blob"><stop offset="0" stop-color="#fff"/><stop offset="0.3" stop-color="#fff" stop-opacity="0.75"/><stop offset="1" stop-color="#fff" stop-opacity="0"/></radialGradient><radialGradient id="sky" cx="0.4" cy="0.4" r="0.8"><stop offset="0" stop-color="#120927"/><stop offset="1" stop-color="#06040f" stop-opacity="0"/></radialGradient><filter id="haze" filterUnits="userSpaceOnUse" x="0" y="0" width="{w}" height="{h}"><feGaussianBlur stdDeviation="20"/></filter>{gas}<filter id="grain" filterUnits="userSpaceOnUse" x="0" y="0" width="64" height="64"><feTurbulence type="fractalNoise" baseFrequency="0.85" numOctaves="2" seed="3" stitchTiles="stitch"/><feColorMatrix type="matrix" values="2.4 0 0 0 -0.7  2.4 0 0 0 -0.7  2.4 0 0 0 -0.7  0 0 0 0 0.06"/></filter><pattern id="tile" patternUnits="userSpaceOnUse" width="64" height="64"><rect width="64" height="64" fill="#fff" filter="url(#grain)"/></pattern></defs><rect x="0" y="0" width="{w}" height="{h}" fill="#06040f"/><rect x="0" y="0" width="{w}" height="{h}" fill="url(#sky)"/><g filter="url(#haze)" opacity="0.3">{haze}</g><g filter="url(#gas)">{blobs}</g><g>{dots}</g><rect x="0" y="0" width="{w}" height="{h}" fill="url(#tile)"/></svg>"##
    )
}

#[test]
fn nebula_like_scene_meets_the_bar_with_pigment_effects() {
    let svg = nebula(480, 270, 300);
    let c = pigment_svg::convert(&svg).expect("converts");
    assert!(c.warnings.is_empty(), "{:?}", c.warnings);
    let scene = cmd::decode(&c.commands).expect("a valid command buffer");
    let mut kinds = (0, 0, 0);
    fn walk(ops: &[Op], k: &mut (usize, usize, usize)) {
        for op in ops {
            match op {
                Op::NoiseLayers { opts, shape } => {
                    k.0 += 1;
                    assert_eq!(opts.sources.len(), 2);
                    assert_eq!(opts.layers.len(), 3);
                    walk(shape, k);
                }
                Op::Grain(_) => k.1 += 1,
                Op::Group { opts, children, .. } => {
                    if opts.blur > 0.0 {
                        k.2 += 1;
                    }
                    walk(children, k);
                }
                _ => {}
            }
        }
    }
    walk(&scene.ops, &mut kinds);
    assert_eq!(
        kinds,
        (1, 1, 1),
        "one noise layers op, one grain, one blurred group"
    );
    common::assert_parity(&svg);
}
