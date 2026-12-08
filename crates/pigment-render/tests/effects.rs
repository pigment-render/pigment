//! Effects (group blur and colour matrix, noise layers, grain) in Exact and Fast, compared with
//! resvg rendering the equivalent hand-written SVG (see `common` for the fidelity bar).
//!
//! Every case is rendered by its own test in Exact, and again by `fast_meets_bar_for_each` in
//! Fast: Fast computes blurred content on a coarse grid and must still meet the bar.

mod common;

use common::{Fidelity, Region, assert_bar, drew_in, fidelity, resvg_render};
use pigment_render::builder::SceneBuilder;
use pigment_render::cmd::{
    ColorSpace, DrawOpts, GrainOpts, GroupOpts, NoiseKind, NoiseLayer, NoiseLayersOpts,
    NoiseSource, Paint, Region as CmdRegion, Shape, Spread, Stop,
};
use pigment_render::scenes::{self, mix, rotate_about, tint_matrix};
use pigment_render::{Image, Quality, render};

fn hex(rgb: u32, a: f32) -> [f32; 4] {
    let c = |s: u32| ((rgb >> s) & 0xff) as f32 / 255.0;
    [c(16), c(8), c(0), a]
}

fn solid(rgb: u32, a: f32) -> Paint {
    Paint::Solid(hex(rgb, a))
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> Shape {
    Shape::Rect {
        x,
        y,
        w,
        h,
        rx: 0.0,
    }
}

fn ellipse(cx: f32, cy: f32, rx: f32, ry: f32) -> Shape {
    Shape::Ellipse { cx, cy, rx, ry }
}

fn region(x: f32, y: f32, w: f32, h: f32) -> CmdRegion {
    CmdRegion { x, y, w, h }
}

fn plain() -> DrawOpts {
    DrawOpts::default()
}

/// One parity case: a scene for Pigment and the SVG that means the same.
struct Case {
    name: &'static str,
    w: u32,
    h: u32,
    /// Crop origin (scene point at device pixel 0, 0).
    view: (f32, f32),
    build: Box<dyn Fn(&mut SceneBuilder)>,
    /// SVG body (and defs) in scene coordinates.
    svg: String,
}

impl Case {
    fn render(&self, q: Quality) -> Image {
        let mut b = SceneBuilder::with_view(self.w, self.h, self.view.0, self.view.1);
        (self.build)(&mut b);
        render(&b.finish(), q, &[]).expect("renders")
    }

    fn reference(&self) -> Vec<u8> {
        let (w, h) = (self.w, self.h);
        let (vx, vy) = self.view;
        let doc = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="{vx} {vy} {w} {h}">{}</svg>"#,
            self.svg
        );
        resvg_render(&doc, w, h)
    }

    /// Render in `q`, compare with resvg over the whole canvas and over the drawn region (where
    /// the reference differs from the plain background), print and assert the bar on both.
    /// Returns the whole-canvas numbers.
    fn check(&self, q: Quality) -> Fidelity {
        let got = self.render(q);
        let want = self.reference();
        let all = Region::all(self.w, self.h);
        assert!(
            drew_in(&want, self.w, all),
            "{}: reference is empty",
            self.name
        );
        let (f, drawn) = self.compare(&got.rgba, &want);
        assert_bar(&format!("{} {q:?}", self.name), &f);
        if let Some(d) = drawn {
            assert_bar(&format!("{} {q:?} drawn region", self.name), &d);
        }
        f
    }

    /// Fidelity over the whole canvas and over the drawn region (when there is one), printed.
    fn compare(&self, got: &[u8], want: &[u8]) -> (Fidelity, Option<Fidelity>) {
        let f = fidelity(got, want, self.w, Region::all(self.w, self.h));
        println!("fidelity {}: {f}", self.name);
        let d = drawn_region(want, self.w).map(|r| fidelity(got, want, self.w, r));
        if let Some(d) = &d {
            println!("fidelity {} (drawn region): {d}", self.name);
        }
        (f, d)
    }
}

/// The bounding box of the pixels of `rgba` (`width` wide) that differ from the background
/// colour, or `None` when every pixel is background.
fn drawn_region(rgba: &[u8], width: u32) -> Option<Region> {
    let bg = [(BG >> 16) as u8, (BG >> 8) as u8, BG as u8, 255];
    let w = width as usize;
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
    for (i, p) in rgba.as_chunks::<4>().0.iter().enumerate() {
        if *p != bg {
            let (x, y) = (i % w, i / w);
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x + 1);
            y1 = y1.max(y + 1);
        }
    }
    (x0 < x1).then(|| Region {
        x: x0 as u32,
        y: y0 as u32,
        w: (x1 - x0) as u32,
        h: (y1 - y0) as u32,
    })
}

const BG: u32 = 0x101828;

fn background(b: &mut SceneBuilder, w: f32, h: f32) {
    b.fill(rect(0.0, 0.0, w, h), solid(BG, 1.0), plain());
}

fn bg_svg(w: u32, h: u32) -> String {
    format!(r##"<rect width="{w}" height="{h}" fill="#101828"/>"##)
}

/// σ 8 (the box path) on a two colour layer, linearRGB.
fn case_blur_box_std_8() -> Case {
    let (w, h) = (128, 96);
    Case {
        name: "blur_box_std_8",
        w,
        h,
        view: (0.0, 0.0),
        build: Box::new(move |b| {
            background(b, w as f32, h as f32);
            b.group(
                GroupOpts {
                    blur: 8.0,
                    region: Some(region(0.0, 0.0, w as f32, h as f32)),
                    ..GroupOpts::default()
                },
                None,
                |b| {
                    b.fill(rect(24.0, 20.0, 44.0, 40.0), solid(0xff8822, 1.0), plain());
                    b.fill(
                        ellipse(80.0, 56.0, 26.0, 18.0),
                        solid(0x22ddaa, 0.8),
                        plain(),
                    );
                },
            );
        }),
        svg: format!(
            r##"<defs><filter id="f" filterUnits="userSpaceOnUse" x="0" y="0" width="{w}" height="{h}">
                  <feGaussianBlur stdDeviation="8"/></filter></defs>{}
                <g filter="url(#f)"><rect x="24" y="20" width="44" height="40" fill="#ff8822"/>
                  <ellipse cx="80" cy="56" rx="26" ry="18" fill="#22ddaa" fill-opacity="0.8"/></g>"##,
            bg_svg(w, h)
        ),
    }
}

/// σ 1.5 (resvg's IIR path), sRGB.
fn case_blur_iir_std_1_5() -> Case {
    let (w, h) = (96, 72);
    Case {
        name: "blur_iir_std_1_5",
        w,
        h,
        view: (0.0, 0.0),
        build: Box::new(move |b| {
            background(b, w as f32, h as f32);
            b.group(
                GroupOpts {
                    blur: 1.5,
                    region: Some(region(0.0, 0.0, w as f32, h as f32)),
                    color_space: ColorSpace::Srgb,
                    ..GroupOpts::default()
                },
                None,
                |b| {
                    b.fill(rect(20.0, 14.0, 34.0, 30.0), solid(0xffcc33, 1.0), plain());
                    b.fill(
                        ellipse(60.0, 44.0, 20.0, 14.0),
                        solid(0x5544ff, 0.9),
                        plain(),
                    );
                },
            );
        }),
        svg: format!(
            r##"<defs><filter id="f" filterUnits="userSpaceOnUse" x="0" y="0" width="{w}" height="{h}" color-interpolation-filters="sRGB">
                  <feGaussianBlur stdDeviation="1.5"/></filter></defs>{}
                <g filter="url(#f)"><rect x="20" y="14" width="34" height="30" fill="#ffcc33"/>
                  <ellipse cx="60" cy="44" rx="20" ry="14" fill="#5544ff" fill-opacity="0.9"/></g>"##,
            bg_svg(w, h)
        ),
    }
}

/// Content crossing the filter region's edge: resvg blurs inside the region with transparent
/// outside, so the blur falls off at the region edge and nothing shows past it. One flat colour
/// (Fast keeps alpha only).
fn case_region_edge() -> Case {
    let (w, h) = (120, 90);
    Case {
        name: "blur_at_region_edge",
        w,
        h,
        view: (0.0, 0.0),
        build: Box::new(move |b| {
            background(b, w as f32, h as f32);
            b.group(
                GroupOpts {
                    blur: 6.0,
                    opacity: 0.8,
                    region: Some(region(16.0, 12.0, 80.0, 60.0)),
                    ..GroupOpts::default()
                },
                None,
                |b| {
                    b.fill(rect(4.0, 30.0, 50.0, 30.0), solid(0x66aaff, 1.0), plain());
                    b.fill(
                        ellipse(88.0, 40.0, 22.0, 30.0),
                        solid(0x66aaff, 0.6),
                        plain(),
                    );
                },
            );
        }),
        svg: format!(
            r##"<defs><filter id="f" filterUnits="userSpaceOnUse" x="16" y="12" width="80" height="60">
                  <feGaussianBlur stdDeviation="6"/></filter></defs>{}
                <g filter="url(#f)" opacity="0.8"><rect x="4" y="30" width="50" height="30" fill="#66aaff"/>
                  <ellipse cx="88" cy="40" rx="22" ry="30" fill="#66aaff" fill-opacity="0.6"/></g>"##,
            bg_svg(w, h)
        ),
    }
}

/// A fractional region in a crop window whose origin is not on the coarse grid.
fn case_region_origin_off_grid() -> Case {
    let (w, h) = (112, 88);
    let (vx, vy) = (37.0, 21.0);
    let stops = vec![
        Stop {
            offset: 0.0,
            color: hex(0xffee88, 1.0),
        },
        Stop {
            offset: 1.0,
            color: hex(0xcc2266, 0.7),
        },
    ];
    Case {
        name: "region_origin_off_grid",
        w,
        h,
        view: (vx, vy),
        build: Box::new(move |b| {
            b.fill(rect(vx, vy, w as f32, h as f32), solid(BG, 1.0), plain());
            b.group(
                GroupOpts {
                    blur: 5.0,
                    region: Some(region(50.3, 30.6, 70.5, 55.2)),
                    ..GroupOpts::default()
                },
                None,
                |b| {
                    b.fill(
                        ellipse(85.0, 58.0, 28.0, 20.0),
                        Paint::Linear {
                            x1: 57.0,
                            y1: 38.0,
                            x2: 113.0,
                            y2: 78.0,
                            spread: Spread::Pad,
                            transform: None,
                            stops: stops.clone(),
                        },
                        plain(),
                    );
                    b.fill(rect(44.0, 70.0, 30.0, 20.0), solid(0x33ff99, 1.0), plain());
                },
            );
        }),
        svg: format!(
            r##"<defs><filter id="f" filterUnits="userSpaceOnUse" x="50.3" y="30.6" width="70.5" height="55.2">
                  <feGaussianBlur stdDeviation="5"/></filter>
                <linearGradient id="lg" gradientUnits="userSpaceOnUse" x1="57" y1="38" x2="113" y2="78">
                  <stop offset="0" stop-color="#ffee88"/><stop offset="1" stop-color="#cc2266" stop-opacity="0.7"/></linearGradient></defs>
                <rect x="{vx}" y="{vy}" width="{w}" height="{h}" fill="#101828"/>
                <g filter="url(#f)"><ellipse cx="85" cy="58" rx="28" ry="20" fill="url(#lg)"/>
                  <rect x="44" y="70" width="30" height="20" fill="#33ff99"/></g>"##
        ),
    }
}

const SWAP: [f32; 20] = [
    0.0, 0.0, 1.0, 0.0, 0.0, //
    0.2, 0.8, 0.0, 0.0, 0.05, //
    1.0, 0.0, 0.0, 0.0, 0.0, //
    0.0, 0.0, 0.0, 0.7, 0.0,
];

/// A colour matrix then σ 4, in sRGB and in linearRGB.
fn case_color_matrix(space: ColorSpace) -> Case {
    let (w, h) = (100, 80);
    let css = match space {
        ColorSpace::Srgb => "sRGB",
        ColorSpace::Linear => "linearRGB",
    };
    let m = SWAP.map(|v| v.to_string()).join(" ");
    Case {
        name: match space {
            ColorSpace::Srgb => "color_matrix_srgb",
            ColorSpace::Linear => "color_matrix_linear",
        },
        w,
        h,
        view: (0.0, 0.0),
        build: Box::new(move |b| {
            background(b, w as f32, h as f32);
            b.group(
                GroupOpts {
                    blur: 4.0,
                    color_matrix: Some(SWAP),
                    color_space: space,
                    region: Some(region(6.0, 6.0, 88.0, 68.0)),
                    ..GroupOpts::default()
                },
                None,
                |b| {
                    b.fill(rect(18.0, 16.0, 36.0, 30.0), solid(0xff8822, 1.0), plain());
                    b.fill(
                        ellipse(62.0, 48.0, 20.0, 15.0),
                        solid(0x22ddaa, 0.7),
                        plain(),
                    );
                },
            );
        }),
        svg: format!(
            r##"<defs><filter id="f" filterUnits="userSpaceOnUse" x="6" y="6" width="88" height="68" color-interpolation-filters="{css}">
                  <feColorMatrix type="matrix" values="{m}"/><feGaussianBlur stdDeviation="4"/></filter></defs>{}
                <g filter="url(#f)"><rect x="18" y="16" width="36" height="30" fill="#ff8822"/>
                  <ellipse cx="62" cy="48" rx="20" ry="15" fill="#22ddaa" fill-opacity="0.7"/></g>"##,
            bg_svg(w, h)
        ),
    }
}

/// The white blob gradient of nebula on a rotated ellipse (box units resolved into the
/// transform).
fn blob(b: &mut SceneBuilder, cx: f32, cy: f32, rx: f32, ry: f32, deg: f32) {
    let white = |a: f32| [1.0, 1.0, 1.0, a];
    b.fill(
        ellipse(cx, cy, rx, ry),
        Paint::Radial {
            cx: 0.5,
            cy: 0.5,
            r: 0.5,
            fx: 0.5,
            fy: 0.5,
            spread: Spread::Pad,
            transform: Some([2.0 * rx, 0.0, 0.0, 2.0 * ry, cx - rx, cy - ry]),
            stops: vec![
                Stop {
                    offset: 0.0,
                    color: white(1.0),
                },
                Stop {
                    offset: 0.3,
                    color: white(0.75),
                },
                Stop {
                    offset: 0.65,
                    color: white(0.3),
                },
                Stop {
                    offset: 1.0,
                    color: white(0.0),
                },
            ],
        },
        DrawOpts {
            opacity: 1.0,
            transform: Some(rotate_about(deg, cx, cy)),
        },
    );
}

const BLOBS: [(f32, f32, f32, f32, f32); 6] = [
    (40.0, 70.0, 34.0, 24.0, 20.0),
    (78.0, 58.0, 40.0, 28.0, 140.0),
    (118.0, 76.0, 36.0, 30.0, 75.0),
    (156.0, 62.0, 42.0, 26.0, 10.0),
    (190.0, 84.0, 30.0, 22.0, 100.0),
    (100.0, 110.0, 50.0, 18.0, 170.5),
];

const BLOB_GRADIENT: &str = r##"<radialGradient id="blob"><stop offset="0" stop-color="#fff"/><stop offset="0.3" stop-color="#fff" stop-opacity="0.75"/><stop offset="0.65" stop-color="#fff" stop-opacity="0.3"/><stop offset="1" stop-color="#fff" stop-opacity="0"/></radialGradient>"##;

/// The gas group: the blobs, white, filtered by `#gas`.
fn gas_group_svg() -> String {
    let mut s = String::from(r#"<g filter="url(#gas)">"#);
    for (cx, cy, rx, ry, deg) in BLOBS {
        s.push_str(&format!(
            r#"<ellipse cx="{cx}" cy="{cy}" rx="{rx}" ry="{ry}" transform="rotate({deg} {cx} {cy})" fill="url(#blob)"/>"#
        ));
    }
    s.push_str("</g>");
    s
}

/// nebula's gas: a fractalNoise and a turbulence source feeding five layers (soft gas, blurred
/// a lot; filaments read through a negative gain, blurred a little; dark dust), each multiplied
/// by the white blobs' alpha, blurred, then merged in order.
fn gas_opts(space: ColorSpace) -> NoiseLayersOpts {
    let (c1, c2, c3) = (0x6a2bd9, 0xe0459b, 0x3f8cff);
    let more = 0.25 * 0.7;
    let layers = [
        (0u32, 0usize, c1, 2.4, 0.95 - more, 6.0, 0.865),
        (0, 1, c3, 3.0, 1.35 - more, 6.0, 0.865),
        (1, 0, c2, -3.2, -0.95 - more, 2.5, 0.715),
        (1, 1, mix(c2, 0xffffff, 0.45), -4.0, -0.7 - more, 2.5, 0.715),
        (0, 2, 0x040209, 4.0, 2.1, 9.0, 0.75),
    ];
    NoiseLayersOpts {
        sources: vec![
            NoiseSource {
                kind: NoiseKind::FractalNoise,
                base_frequency: [0.03, 0.03],
                octaves: 2,
                seed: 17,
                stitch: false,
            },
            NoiseSource {
                kind: NoiseKind::Turbulence,
                base_frequency: [0.037, 0.037],
                octaves: 4,
                seed: 5,
                stitch: false,
            },
        ],
        layers: layers
            .iter()
            .map(|&(source, ch, col, gain, cut, blur, op)| NoiseLayer {
                source,
                matrix: tint_matrix(col, gain as f32, cut as f32, ch),
                opacity: op as f32,
                blur: blur as f32,
            })
            .collect(),
        region: region(12.0, 10.0, 196.0, 130.0),
        color_space: space,
        opacity: 1.0,
    }
}

fn noise_filter_svg(opts: &NoiseLayersOpts) -> String {
    let r = opts.region;
    let css = match opts.color_space {
        ColorSpace::Srgb => "sRGB",
        ColorSpace::Linear => "linearRGB",
    };
    let mut f = format!(
        r#"<filter id="gas" filterUnits="userSpaceOnUse" x="{}" y="{}" width="{}" height="{}" color-interpolation-filters="{css}">"#,
        r.x, r.y, r.w, r.h
    );
    for (i, s) in opts.sources.iter().enumerate() {
        let kind = match s.kind {
            NoiseKind::Turbulence => "turbulence",
            NoiseKind::FractalNoise => "fractalNoise",
        };
        f.push_str(&format!(
            r#"<feTurbulence type="{kind}" baseFrequency="{} {}" numOctaves="{}" seed="{}" result="s{i}"/>"#,
            s.base_frequency[0], s.base_frequency[1], s.octaves, s.seed
        ));
    }
    for (i, l) in opts.layers.iter().enumerate() {
        let m: Vec<String> = l.matrix.iter().map(|v| v.to_string()).collect();
        f.push_str(&format!(
            r#"<feColorMatrix in="s{}" type="matrix" values="{}"/><feComposite in2="SourceGraphic" operator="arithmetic" k1="{}"/><feGaussianBlur stdDeviation="{}" result="l{i}"/>"#,
            l.source,
            m.join(" "),
            l.opacity,
            l.blur
        ));
    }
    f.push_str("<feMerge>");
    for i in 0..opts.layers.len() {
        f.push_str(&format!(r#"<feMergeNode in="l{i}"/>"#));
    }
    f.push_str("</feMerge></filter>");
    f
}

fn case_noise_gas(space: ColorSpace) -> Case {
    let (w, h) = (220, 150);
    let opts = gas_opts(space);
    let svg = format!(
        "{}<defs>{}{BLOB_GRADIENT}</defs>{}",
        bg_svg(w, h),
        noise_filter_svg(&opts),
        gas_group_svg()
    );
    Case {
        name: match space {
            ColorSpace::Srgb => "noise_layers_nebula_gas_srgb",
            ColorSpace::Linear => "noise_layers_nebula_gas_linear",
        },
        w,
        h,
        view: (0.0, 0.0),
        build: Box::new(move |b| {
            background(b, w as f32, h as f32);
            b.noise_layers(opts.clone(), |b| {
                for (cx, cy, rx, ry, deg) in BLOBS {
                    blob(b, cx, cy, rx, ry, deg);
                }
            });
        }),
        svg,
    }
}

/// A gas cut by its noise region: `opts.region` cuts the blobs (given as cx, cy, rx, ry, deg).
fn case_noise_cut(
    name: &'static str,
    (w, h): (u32, u32),
    opts: NoiseLayersOpts,
    blobs: Vec<(f32, f32, f32, f32, f32)>,
) -> Case {
    let mut svg = format!(
        "{}<defs>{}{BLOB_GRADIENT}</defs>",
        bg_svg(w, h),
        noise_filter_svg(&opts)
    );
    svg.push_str(r#"<g filter="url(#gas)">"#);
    for &(cx, cy, rx, ry, deg) in &blobs {
        svg.push_str(&format!(
            r#"<ellipse cx="{cx}" cy="{cy}" rx="{rx}" ry="{ry}" transform="rotate({deg} {cx} {cy})" fill="url(#blob)"/>"#
        ));
    }
    svg.push_str("</g>");
    Case {
        name,
        w,
        h,
        view: (0.0, 0.0),
        build: Box::new(move |b| {
            background(b, w as f32, h as f32);
            b.noise_layers(opts.clone(), |b| {
                for &(cx, cy, rx, ry, deg) in &blobs {
                    blob(b, cx, cy, rx, ry, deg);
                }
            });
        }),
        svg,
    }
}

/// The blobs of the cut cases: [`BLOBS`] strung down a tall canvas, grown, their centres
/// around x = `x`.
fn tall_blobs(x: f32) -> Vec<(f32, f32, f32, f32, f32)> {
    BLOBS
        .iter()
        .enumerate()
        .map(|(i, &(cx, cy, rx, ry, deg))| {
            (cx - 70.0 + x, cy + 45.0 * i as f32, rx * 1.4, ry * 1.4, deg)
        })
        .collect()
}

/// nebula's "drift" gas on a phone canvas (Seedwall oled-quote, seed 1, 1179x2556): the
/// filter region starts at x = 0, the canvas edge, and the blobs run past it, so the region cuts
/// lit gas at the left edge. Fast was too bright in columns 0 to 3 there (max error 19).
fn case_noise_cut_left() -> Case {
    let mut opts = gas_opts(ColorSpace::Srgb);
    opts.region = region(0.0, 0.0, 150.0, 380.0);
    case_noise_cut(
        "noise_layers_cut_at_left_edge",
        (180, 420),
        opts,
        tall_blobs(0.0),
    )
}

/// The left cut mirrored: the region ends at x = 150 and the blobs run past it.
fn case_noise_cut_right() -> Case {
    let mut opts = gas_opts(ColorSpace::Srgb);
    opts.region = region(0.0, 0.0, 150.0, 380.0);
    let blobs = tall_blobs(0.0)
        .into_iter()
        .map(|(cx, cy, rx, ry, deg)| (150.0 - cx, cy, rx, ry, -deg))
        .collect();
    case_noise_cut("noise_layers_cut_at_right_edge", (180, 420), opts, blobs)
}

/// A corner cut: the region starts at (30, 24), inside the canvas, and blobs cross both its left
/// and its top edge.
fn case_noise_cut_corner() -> Case {
    let mut opts = gas_opts(ColorSpace::Srgb);
    opts.region = region(30.0, 24.0, 160.0, 130.0);
    let blobs = BLOBS
        .iter()
        .map(|&(cx, cy, rx, ry, deg)| (cx + 6.0, cy - 30.0, rx, ry, deg))
        .collect();
    case_noise_cut("noise_layers_cut_at_corner", (220, 170), opts, blobs)
}

/// Ruling R24: the corner cut with the blobs grown 1.4 times, so dense gas fills the small
/// region. Held to the bar in every quality by `noise_layers_dense_corner_meets_bar` (Fast read
/// 93.648% within 2 over the drawn region before Task 11 round 5); `dense_corner_report` prints
/// each mode for the perf log.
fn case_noise_dense_corner() -> Case {
    let mut opts = gas_opts(ColorSpace::Srgb);
    opts.region = region(30.0, 24.0, 160.0, 130.0);
    let blobs = BLOBS
        .iter()
        .map(|&(cx, cy, rx, ry, deg)| (cx + 6.0, cy - 30.0, rx * 1.4, ry * 1.4, deg))
        .collect();
    case_noise_cut("noise_layers_dense_corner", (220, 170), opts, blobs)
}

/// A region narrower than a grid cell on one axis (6 px wide, steps 5 and 7): no cell is mostly
/// inside it, so the grid cannot be divided by its edge profile.
fn case_noise_cut_narrow() -> Case {
    let mut opts = gas_opts(ColorSpace::Srgb);
    opts.region = region(60.0, 10.0, 6.0, 200.0);
    let blobs = tall_blobs(60.0).into_iter().take(4).collect();
    case_noise_cut("noise_layers_cut_narrow", (140, 240), opts, blobs)
}

/// The benchmark's noise texture (bench/scenes/noise.ts) at `w` x `h`: fractal and turbulence
/// noise tinted into two layers over the whole canvas, the second blurred by 2. Frequencies scale
/// with 1920 / w so every size shows the same look.
fn case_noise_texture(w: u32, h: u32) -> Case {
    let k = 1920.0 / w as f32;
    let opts = NoiseLayersOpts {
        sources: vec![
            NoiseSource {
                kind: NoiseKind::FractalNoise,
                base_frequency: [0.006 * k, 0.006 * k],
                octaves: 4,
                seed: 11,
                stitch: false,
            },
            NoiseSource {
                kind: NoiseKind::Turbulence,
                base_frequency: [0.012 * k, 0.004 * k],
                octaves: 3,
                seed: 29,
                stitch: false,
            },
        ],
        layers: vec![
            NoiseLayer {
                source: 0,
                matrix: [
                    0.0, 0.0, 0.0, 0.0, 0.35, 0.0, 0.0, 0.0, 0.0, 0.45, 0.0, 0.0, 0.0, 0.0, 0.95,
                    1.6, 0.0, 0.0, 0.0, -0.55,
                ],
                opacity: 1.0,
                blur: 0.0,
            },
            NoiseLayer {
                source: 1,
                matrix: [
                    0.0, 0.0, 0.0, 0.0, 0.95, 0.0, 0.0, 0.0, 0.0, 0.4, 0.0, 0.0, 0.0, 0.0, 0.55,
                    1.4, 0.0, 0.0, 0.0, -0.45,
                ],
                opacity: 0.8,
                blur: 2.0,
            },
        ],
        region: region(0.0, 0.0, w as f32, h as f32),
        color_space: ColorSpace::Srgb,
        opacity: 1.0,
    };
    let svg = format!(
        r##"{}<defs>{}</defs><g filter="url(#gas)"><rect width="{w}" height="{h}" fill="#fff"/></g>"##,
        bg_svg(w, h),
        noise_filter_svg(&opts)
    );
    let name: &'static str = Box::leak(format!("noise_texture_{w}x{h}").into_boxed_str());
    Case {
        name,
        w,
        h,
        view: (0.0, 0.0),
        build: Box::new(move |b| {
            background(b, w as f32, h as f32);
            b.noise_layers(opts.clone(), |b| {
                b.fill(
                    rect(0.0, 0.0, w as f32, h as f32),
                    solid(0xffffff, 1.0),
                    plain(),
                );
            });
        }),
        svg,
    }
}

/// Big blobs (radii 280 to 340, as the nebula's at about 2000 pixels a side) under the gas
/// layers, whose blurs (6, 2.5 and 9: grid steps 5, 2 and 7) share only a step 1 grid. The
/// blobs' gradients are gentle enough for the direct mask to be evaluated on a coarser grid
/// than that (`fast::mask_step`: step 2 or more) and interpolated onto it, the path only the 4K
/// golden reached before (round 6 review).
fn case_noise_coarse_mask() -> Case {
    let mut opts = gas_opts(ColorSpace::Srgb);
    opts.region = region(0.0, 0.0, 760.0, 620.0);
    let blobs = vec![
        (300.0, 300.0, 340.0, 290.0, 20.0),
        (460.0, 330.0, 320.0, 280.0, 140.0),
        (390.0, 250.0, 300.0, 285.0, 75.0),
    ];
    case_noise_cut("noise_layers_coarse_mask", (760, 620), opts, blobs)
}

/// The direct blob mask on a grid coarser than the layers' meets the bar against resvg, in Fast
/// and Turbo, and the case does take that path in both.
#[test]
fn noise_layers_coarse_mask_matches_resvg() {
    let case = case_noise_coarse_mask();
    for q in [Quality::Fast, Quality::Turbo] {
        let before = pigment_render::coarse::coarse_masks();
        case.check(q);
        assert!(
            pigment_render::coarse::coarse_masks() > before,
            "{q:?}: the mask was not made on a coarser grid"
        );
    }
}

/// The benchmark's noise texture at 4K, where Fast left a 23-level hole (resvg's premultiplied
/// round trip of the turbulence makes a speck there) and 1080p happened to pass.
#[test]
fn noise_texture_4k_matches_resvg() {
    let case = case_noise_texture(3840, 2160);
    case.check(Quality::Fast);
    case.check(Quality::Exact);
}

#[test]
fn noise_texture_1080p_matches_resvg() {
    let case = case_noise_texture(1920, 1080);
    case.check(Quality::Fast);
}

/// A region narrower than a grid cell: Fast must not apply the edge falloff twice.
#[test]
fn noise_layers_narrow_region_match_resvg() {
    let case = case_noise_cut_narrow();
    case.check(Quality::Exact);
    case.check(Quality::Fast);
}

fn grain_opts(alpha: f32) -> GrainOpts {
    GrainOpts {
        source: NoiseSource {
            kind: NoiseKind::FractalNoise,
            base_frequency: [0.85, 0.85],
            octaves: 2,
            seed: 3,
            stitch: true,
        },
        matrix: [
            2.4, 0.0, 0.0, 0.0, -0.7, //
            2.4, 0.0, 0.0, 0.0, -0.7, //
            2.4, 0.0, 0.0, 0.0, -0.7, //
            0.0, 0.0, 0.0, 0.0, alpha,
        ],
        tile_w: 256.0,
        tile_h: 256.0,
        color_space: ColorSpace::Linear,
        opacity: 1.0,
    }
}

fn grain_svg(w: u32, h: u32, alpha: f32) -> String {
    format!(
        r##"<defs><filter id="gf" filterUnits="userSpaceOnUse" x="0" y="0" width="256" height="256">
              <feTurbulence type="fractalNoise" baseFrequency="0.85" numOctaves="2" seed="3" stitchTiles="stitch"/>
              <feColorMatrix type="matrix" values="2.4 0 0 0 -0.7 2.4 0 0 0 -0.7 2.4 0 0 0 -0.7 0 0 0 0 {alpha}"/></filter>
            <pattern id="gt" patternUnits="userSpaceOnUse" width="256" height="256"><rect width="256" height="256" fill="#fff" filter="url(#gf)"/></pattern></defs>
            <rect width="{w}" height="{h}" fill="url(#gt)"/>"##
    )
}

/// nebula's grain: a 256 tile of stitched fractalNoise through a colour matrix in linearRGB,
/// repeated over the canvas (here 3 x 2 tiles, the last ones cut).
fn case_grain() -> Case {
    let (w, h) = (600, 300);
    Case {
        name: "grain_tile_linear_stitched",
        w,
        h,
        view: (0.0, 0.0),
        build: Box::new(move |b| {
            background(b, w as f32, h as f32);
            b.grain(grain_opts(0.3));
        }),
        svg: format!("{}{}", bg_svg(w, h), grain_svg(w, h, 0.3)),
    }
}

fn all_cases() -> Vec<Case> {
    vec![
        case_blur_box_std_8(),
        case_blur_iir_std_1_5(),
        case_region_edge(),
        case_region_origin_off_grid(),
        case_color_matrix(ColorSpace::Srgb),
        case_color_matrix(ColorSpace::Linear),
        case_noise_gas(ColorSpace::Srgb),
        case_noise_gas(ColorSpace::Linear),
        case_noise_cut_left(),
        case_noise_cut_right(),
        case_noise_cut_corner(),
        case_grain(),
    ]
}

#[test]
fn blur_box_std_8() {
    case_blur_box_std_8().check(Quality::Exact);
}

#[test]
fn blur_iir_std_1_5() {
    let f = case_blur_iir_std_1_5().check(Quality::Exact);
    assert!(
        f.max_err <= 1,
        "the IIR path copies resvg's arithmetic: {f}"
    );
}

#[test]
fn blur_at_region_edge_matches_resvg_falloff() {
    let case = case_region_edge();
    case.check(Quality::Exact);
    // Nothing past the region's edge, in either quality.
    for q in [Quality::Exact, Quality::Fast] {
        let img = case.render(q);
        let p = common::pixel(&img, 10, 45);
        let bg = [0x10, 0x18, 0x28, 0xff];
        assert_eq!(p, bg, "{q:?}: blur leaked past the region edge");
    }
}

#[test]
fn region_origin_off_grid() {
    case_region_origin_off_grid().check(Quality::Exact);
}

#[test]
fn color_matrix_srgb_and_linear() {
    for space in [ColorSpace::Srgb, ColorSpace::Linear] {
        case_color_matrix(space).check(Quality::Exact);
    }
}

#[test]
fn noise_layers_nebula_gas() {
    for space in [ColorSpace::Srgb, ColorSpace::Linear] {
        let f = case_noise_gas(space).check(Quality::Exact);
        // Exact follows resvg's 8-bit filter pipeline step by step; a few pixels (under 0.01%)
        // land one more level off where the merge rounds differently.
        assert!(
            f.max_err <= 3,
            "Exact copies resvg's 8-bit filter pipeline: {f}"
        );
    }
}

#[test]
fn grain_tile_linear_stitched() {
    let f = case_grain().check(Quality::Exact);
    assert!(f.max_err <= 1, "Exact copies resvg's grain tile: {f}");
}

#[test]
fn noise_layers_cut_at_left_edge_matches_resvg() {
    let case = case_noise_cut_left();
    case.check(Quality::Exact);
    case.check(Quality::Fast);
    // The columns at the cut on their own: the bar holds there too.
    let want = case.reference();
    let got = case.render(Quality::Fast);
    let edge = Region {
        x: 0,
        y: 0,
        w: 4,
        h: case.h,
    };
    let f = fidelity(&got.rgba, &want, case.w, edge);
    println!("fidelity {} Fast (columns 0 to 3): {f}", case.name);
    assert_bar("left edge columns Fast", &f);
}

#[test]
fn fast_meets_bar_for_each() {
    let mut failed = Vec::new();
    for case in all_cases() {
        let got = case.render(Quality::Fast);
        let want = case.reference();
        let (f, drawn) = case.compare(&got.rgba, &want);
        if !common::meets_bar(&f) {
            failed.push(format!("{}: {f}", case.name));
        }
        if let Some(d) = drawn.filter(|d| !common::meets_bar(d)) {
            failed.push(format!("{} (drawn region): {d}", case.name));
        }
    }
    assert!(
        failed.is_empty(),
        "below the bar in Fast:\n{}",
        failed.join("\n")
    );
}

/// The coarse grid is anchored to scene coordinates, so a Fast crop is the same window of the
/// Fast full render (up to float rounding of the grid's position).
#[test]
fn fast_crop_lines_up_with_full_render() {
    let (w, h) = (220u32, 150u32);
    let (vx, vy, cw, ch) = (37u32, 23u32, 140u32, 100u32);
    let scene = |b: &mut SceneBuilder| {
        background(b, w as f32, h as f32);
        b.group(
            GroupOpts {
                blur: 12.0,
                opacity: 0.6,
                region: Some(region(0.0, 0.0, w as f32, h as f32)),
                ..GroupOpts::default()
            },
            None,
            |b| {
                b.fill(
                    ellipse(90.0, 70.0, 50.0, 30.0),
                    solid(0x6a2bd9, 0.5),
                    plain(),
                );
            },
        );
        b.noise_layers(gas_opts(ColorSpace::Srgb), |b| {
            for (cx, cy, rx, ry, deg) in BLOBS {
                blob(b, cx, cy, rx, ry, deg);
            }
        });
    };
    let mut full = SceneBuilder::new(w, h);
    scene(&mut full);
    let full = render(&full.finish(), Quality::Fast, &[]).expect("renders");
    let mut crop = SceneBuilder::with_view(cw, ch, vx as f32, vy as f32);
    scene(&mut crop);
    let crop = render(&crop.finish(), Quality::Fast, &[]).expect("renders");
    let mut window = Vec::new();
    for y in vy..vy + ch {
        let i = ((y * w + vx) * 4) as usize;
        window.extend_from_slice(&full.rgba[i..i + (cw * 4) as usize]);
    }
    let f = fidelity(&crop.rgba, &window, cw, Region::all(cw, ch));
    println!("fast crop vs window: {f}");
    assert!(f.max_err <= 1, "Fast crop does not line up: {f}");
}

/// Effects at the smallest canvas and at an odd phone size, in both qualities.
#[test]
fn odd_sizes_1x1_and_1179x2556() {
    for (w, h) in [(1u32, 1u32), (1179, 2556)] {
        let (wf, hf) = (w as f32, h as f32);
        let gas = NoiseLayersOpts {
            region: region(0.0, 0.0, wf.min(220.0), hf.min(150.0)),
            ..gas_opts(ColorSpace::Srgb)
        };
        let case = Case {
            name: if w == 1 { "odd_1x1" } else { "odd_1179x2556" },
            w,
            h,
            view: (0.0, 0.0),
            build: Box::new({
                let gas = gas.clone();
                move |b| {
                    background(b, wf, hf);
                    b.group(
                        GroupOpts {
                            blur: 20.0,
                            opacity: 0.5,
                            region: Some(region(0.0, 0.0, wf, hf)),
                            ..GroupOpts::default()
                        },
                        None,
                        |b| {
                            b.fill(
                                ellipse(wf * 0.5, hf * 0.4, wf * 0.3, hf * 0.2),
                                solid(0x6a2bd9, 0.5),
                                plain(),
                            );
                        },
                    );
                    b.noise_layers(gas.clone(), |b| {
                        for (cx, cy, rx, ry, deg) in BLOBS {
                            blob(b, cx, cy, rx, ry, deg);
                        }
                    });
                    b.grain(grain_opts(0.2));
                }
            }),
            svg: format!(
                r##"{}<defs><filter id="h" filterUnits="userSpaceOnUse" x="0" y="0" width="{w}" height="{h}"><feGaussianBlur stdDeviation="20"/></filter>{}{BLOB_GRADIENT}</defs>
                    <g filter="url(#h)" opacity="0.5"><ellipse cx="{}" cy="{}" rx="{}" ry="{}" fill="#6a2bd9" fill-opacity="0.5"/></g>{}{}"##,
                bg_svg(w, h),
                noise_filter_svg(&gas),
                wf * 0.5,
                hf * 0.4,
                wf * 0.3,
                hf * 0.2,
                gas_group_svg(),
                grain_svg(w, h, 0.2)
            ),
        };
        // The grain covers the canvas, so the drawn region is all of it: the gas, a small part,
        // is measured on its own too.
        let gas_box = Region {
            x: 0,
            y: 0,
            w: w.min(220),
            h: h.min(150),
        };
        let want = case.reference();
        for q in [Quality::Exact, Quality::Fast] {
            case.check(q);
            let got = case.render(q);
            let f = fidelity(&got.rgba, &want, w, gas_box);
            println!("fidelity {} {q:?} (gas region): {f}", case.name);
            assert_bar(&format!("{} {q:?} gas region", case.name), &f);
        }
    }
}

/// The speed-gate scene (Ruling R2) at a reduced size: Exact proves the scene's SVG semantics
/// against resvg, and Fast meets the bar.
#[test]
fn nebula_scene_matches_resvg() {
    let s = scenes::nebula_violet(480, 270);
    let want = resvg_render(&s.svg, s.width, s.height);
    for q in [Quality::Exact, Quality::Fast] {
        let got = render(&s.cmds, q, &[]).expect("renders");
        let f = fidelity(&got.rgba, &want, s.width, Region::all(s.width, s.height));
        println!("fidelity nebula 480x270 {q:?}: {f}");
        assert_bar(&format!("nebula {q:?}"), &f);
    }
}

/// A noise layers op whose region is far larger than the memory budget allows (it is cut to the
/// canvas limit, 25 canvases): Exact falls back to the canvas box, and Fast must render too, the
/// same picture within the bar.
#[test]
fn huge_region_noise_layers_render_in_fast_as_in_exact() {
    let (w, h) = (4000u32, 2700u32);
    let mut opts = gas_opts(ColorSpace::Srgb);
    opts.region = region(-1.0e6, -1.0e6, 2.0e6, 2.0e6);
    let mut b = SceneBuilder::new(w, h);
    background(&mut b, w as f32, h as f32);
    b.noise_layers(opts, |b| {
        for (cx, cy, rx, ry, deg) in BLOBS {
            blob(b, cx + 1900.0, cy + 1300.0, rx, ry, deg);
        }
    });
    let cmds = b.finish();
    let exact = render(&cmds, Quality::Exact, &[]).expect("Exact falls back to the canvas box");
    let fast = render(&cmds, Quality::Fast, &[]).expect("Fast renders wherever Exact does");
    let area = Region {
        x: 1880,
        y: 1280,
        w: 200,
        h: 140,
    };
    assert!(drew_in(&exact.rgba, w, area), "the gas shows");
    let f = fidelity(&fast.rgba, &exact.rgba, w, area);
    println!("fidelity huge region Fast vs Exact: {f}");
    assert_bar("huge region Fast vs Exact", &f);
}

/// Ruling R24's dense corner (dense gas cut by a small region) meets the bar against resvg in
/// Exact, Fast and Turbo, over the whole canvas and over the drawn region. Every layer of the
/// gas is one flat colour, the case where Fast must copy resvg's separate truncation of the
/// colour channels (Task 11 round 5).
#[test]
fn noise_layers_dense_corner_meets_bar() {
    let case = case_noise_dense_corner();
    let f = case.check(Quality::Exact);
    assert!(
        f.max_err <= 3,
        "Exact copies resvg's 8-bit filter pipeline: {f}"
    );
    case.check(Quality::Fast);
    case.check(Quality::Turbo);
}

/// Ruling R24's dense corner in Exact, Fast with the coarse frame off and on, and Turbo, for the
/// perf log:
/// `cargo test --release --test effects dense_corner_report -- --ignored --nocapture`.
#[test]
#[ignore]
fn dense_corner_report() {
    use pigment_render::coarse::{Mode, set_mode};
    let case = case_noise_dense_corner();
    let want = case.reference();
    for (q, m) in [
        (Quality::Exact, Mode::Auto),
        (Quality::Fast, Mode::Off),
        (Quality::Fast, Mode::Auto),
        (Quality::Turbo, Mode::Auto),
    ] {
        set_mode(m);
        let got = case.render(q);
        let (f, drawn) = case.compare(&got.rgba, &want);
        let d = drawn.map_or(String::from("-"), |d| d.to_string());
        println!("dense corner, {q:?} coarse {m:?}: whole {f} | drawn {d}");
    }
    set_mode(Mode::Auto);
}
