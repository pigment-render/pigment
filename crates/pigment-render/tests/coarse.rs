//! Fast's coarse frame (Task 11 round 3, ruling R27): the smooth leading ops composited once on
//! a step-2 cell grid, then one final pass per pixel (upsample, the remaining ops per band,
//! grain, output rows). Checked against today's Fast path (`coarse::Mode::Off`), against resvg,
//! and for its fallback rule.

mod common;

use common::{Region, assert_bar, fidelity, resvg_render};
use pigment_render::builder::SceneBuilder;
use pigment_render::cmd::{
    ColorSpace, DrawOpts, GroupOpts, NoiseKind, NoiseLayer, NoiseLayersOpts, NoiseSource, Paint,
    Region as CmdRegion, Shape, Spread, Stop, StrokeStyle,
};
use pigment_render::coarse::{self, Mode, Suffix};
use pigment_render::encode::{EncodeMode, encode_png};
use pigment_render::scenes::{self, tint_matrix};
use pigment_render::{External, Image, Quality, render, render_png};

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

fn circle(cx: f32, cy: f32, r: f32) -> Shape {
    Shape::Ellipse {
        cx,
        cy,
        rx: r,
        ry: r,
    }
}

fn region(x: f32, y: f32, w: f32, h: f32) -> CmdRegion {
    CmdRegion { x, y, w, h }
}

fn plain() -> DrawOpts {
    DrawOpts::default()
}

/// A radial gradient in the box `(x, y, w, h)` (centre and radius as fractions of it).
fn radial_box(bx: [f32; 4], cx: f32, cy: f32, r: f32, stops: &[(f32, u32, f32)]) -> Paint {
    Paint::Radial {
        cx,
        cy,
        r,
        fx: cx,
        fy: cy,
        spread: Spread::Pad,
        transform: Some([bx[2], 0.0, 0.0, bx[3], bx[0], bx[1]]),
        stops: stops
            .iter()
            .map(|&(offset, c, a)| Stop {
                offset,
                color: hex(c, a),
            })
            .collect(),
    }
}

/// A circle filled with a radial gradient that fades to transparent at its edge (the core).
fn glow(b: &mut SceneBuilder, cx: f32, cy: f32, r: f32, stops: &[(f32, u32, f32)], op: f32) {
    let paint = radial_box([cx - r, cy - r, 2.0 * r, 2.0 * r], 0.5, 0.5, 0.5, stops);
    b.fill(
        circle(cx, cy, r),
        paint,
        DrawOpts {
            opacity: op,
            transform: None,
        },
    );
}

const BG: u32 = 0x06040f;

/// Background, sky, haze, gas and core over a `w` x `h` scene: every op smooth.
fn smooth_scene(b: &mut SceneBuilder, w: f32, h: f32) {
    b.fill(rect(0.0, 0.0, w, h), solid(BG, 1.0), plain());
    b.fill(
        rect(0.0, 0.0, w, h),
        radial_box(
            [0.0, 0.0, w, h],
            0.45,
            0.5,
            0.8,
            &[(0.0, 0x2a1460, 1.0), (1.0, BG, 0.0)],
        ),
        plain(),
    );
    b.group(
        GroupOpts {
            opacity: 0.25,
            blur: 30.0,
            region: Some(region(0.0, 0.0, w, h)),
            color_space: ColorSpace::Linear,
            ..GroupOpts::default()
        },
        None,
        |b| {
            b.fill(
                circle(0.4 * w, 0.5 * h, 0.25 * h),
                solid(0x6a2bd9, 0.5),
                plain(),
            );
            b.fill(
                circle(0.6 * w, 0.45 * h, 0.2 * h),
                solid(0x6a2bd9, 0.5),
                plain(),
            );
        },
    );
    b.noise_layers(gas(w, h), |b| {
        b.fill(
            circle(0.45 * w, 0.5 * h, 0.22 * h),
            solid(0xffffff, 1.0),
            plain(),
        );
        b.fill(
            circle(0.58 * w, 0.48 * h, 0.18 * h),
            solid(0xffffff, 1.0),
            plain(),
        );
    });
    glow(
        b,
        0.5 * w,
        0.5 * h,
        0.35 * h,
        &[
            (0.0, 0xffffff, 0.8),
            (0.5, 0xe0459b, 0.3),
            (1.0, 0x6a2bd9, 0.0),
        ],
        1.0,
    );
}

/// Two noise sources and three layers (blurs 6, 4 and 9, all on the cells) over a region that holds the shapes
/// plus three sigma: nothing is cut.
fn gas(w: f32, h: f32) -> NoiseLayersOpts {
    NoiseLayersOpts {
        sources: vec![
            NoiseSource {
                kind: NoiseKind::FractalNoise,
                base_frequency: [0.012, 0.012],
                octaves: 2,
                seed: 11,
                stitch: false,
            },
            NoiseSource {
                kind: NoiseKind::Turbulence,
                base_frequency: [0.015, 0.015],
                octaves: 4,
                seed: 29,
                stitch: false,
            },
        ],
        layers: vec![
            NoiseLayer {
                source: 0,
                matrix: tint_matrix(0x6a2bd9, 2.4, 0.6, 0),
                opacity: 0.9,
                blur: 6.0,
            },
            NoiseLayer {
                source: 1,
                matrix: tint_matrix(0xe0459b, -3.2, -1.1, 0),
                opacity: 0.7,
                blur: 4.0,
            },
            NoiseLayer {
                source: 0,
                matrix: tint_matrix(0x030209, 4.0, 2.1, 2),
                opacity: 0.75,
                blur: 9.0,
            },
        ],
        region: region(0.1 * w, 0.05 * h, 0.8 * w, 0.9 * h),
        color_space: ColorSpace::Srgb,
        opacity: 1.0,
    }
}

/// Small stars and dots, some across band edges and the canvas edges.
fn stars(b: &mut SceneBuilder, w: f32, h: f32) {
    let mut s = 0x9e37_79b9u32;
    let mut next = || {
        s ^= s << 13;
        s ^= s >> 17;
        s ^= s << 5;
        (s >> 8) as f32 / (1 << 24) as f32
    };
    for i in 0..400 {
        let (x, y) = (next() * w, next() * h);
        let r = 0.4 + 2.5 * next() * next();
        let op = 0.2 + 0.7 * next();
        b.fill(
            circle(x, y, r),
            solid(0xfff4e8, 1.0),
            DrawOpts {
                opacity: op,
                transform: None,
            },
        );
        if i % 40 == 0 {
            // A glow: too sharp at its centre for the cell grid, drawn per band.
            glow(
                b,
                x,
                y,
                6.0 + 20.0 * next(),
                &[
                    (0.0, 0xffffff, 0.9),
                    (0.12, 0xfff4e8, 0.35),
                    (1.0, 0xfff4e8, 0.0),
                ],
                0.5,
            );
        }
    }
    // Across the top and bottom canvas edges, and on rows 31, 32, 63 and 64 (band edges).
    for (x, y, r) in [
        (20.0, -1.0, 3.0),
        (60.0, h + 0.5, 2.5),
        (90.0, 31.7, 2.2),
        (130.0, 32.1, 1.3),
        (170.0, 63.9, 4.0),
        (210.0, 64.2, 0.7),
    ] {
        b.fill(circle(x, y, r), solid(0xcfe0ff, 1.0), plain());
    }
}

fn build(w: u32, h: u32, view: (f32, f32), f: impl FnOnce(&mut SceneBuilder)) -> Vec<u8> {
    let mut b = SceneBuilder::with_view(w, h, view.0, view.1);
    f(&mut b);
    b.finish()
}

/// The plan for `cmds` with the coarse frame in `mode`.
fn plan_in(cmds: &[u8], mode: Mode) -> Option<(usize, Suffix)> {
    coarse::set_mode(mode);
    let plan = coarse::describe(cmds).expect("decodes");
    coarse::set_mode(Mode::Auto);
    plan.map(|p| (p.prefix, p.suffix))
}

/// Render in Fast with the coarse frame in `mode`.
fn fast(cmds: &[u8], mode: Mode) -> Image {
    coarse::set_mode(mode);
    let img = render(cmds, Quality::Fast, &[]);
    coarse::set_mode(Mode::Auto);
    img.expect("renders")
}

/// The coarse frame against today's Fast on scenes made only of smooth ops (noise layers put on
/// the cells by `Mode::Every`): the result stays within a few levels of today's (PSNR at least
/// 50 dB).
#[test]
fn coarse_prefix_matches_todays_fast_on_smooth_scenes() {
    for (w, h, view) in [
        (320u32, 200u32, (0.0, 0.0)),
        (301, 187, (0.0, 0.0)),
        (240, 160, (37.0, 23.0)),
        (240, 160, (12.0, 7.0)),
        (240, 160, (12.5, 7.25)),
    ] {
        let (sw, sh) = (320.0, 200.0);
        let cmds = build(w, h, view, |b| smooth_scene(b, sw, sh));
        // Noise layers stay off the cells (`coarse::noise_on_cells`); `Mode::Every` puts them on
        // to exercise the cells with every kind of smooth op.
        assert_eq!(
            plan_in(&cmds, Mode::Auto),
            Some((3, Suffix::Whole)),
            "{w}x{h} {view:?}: up to the noise layers"
        );
        assert_eq!(
            plan_in(&cmds, Mode::Every),
            Some((5, Suffix::Bands)),
            "{w}x{h} {view:?}: every op smooth"
        );
        let got = fast(&cmds, Mode::Every);
        let want = fast(&cmds, Mode::Off);
        let f = fidelity(&got.rgba, &want.rgba, w, Region::all(w, h));
        println!("smooth {w}x{h} {view:?} coarse vs today: {f}");
        assert!(f.psnr >= 50.0 && f.max_err <= 6, "{w}x{h} {view:?}: {f}");
    }
}

/// The full nebula meets the bar against resvg. Its gas (noise layers) stays off the cells, so
/// the prefix is sky, background and haze, and everything from the gas on is drawn as today.
#[test]
fn coarse_nebula_meets_the_bar() {
    for (w, h, want_plan) in [
        (1280u32, 800u32, (3, Suffix::Whole)),
        (800, 1280, (3, Suffix::Whole)),
        (2560, 1600, (3, Suffix::Whole)),
    ] {
        let s = scenes::nebula_violet(w, h);
        let plan = coarse::describe(&s.cmds).expect("decodes").expect("coarse");
        assert_eq!((plan.prefix, plan.suffix), want_plan, "{w}x{h}");
        let got = fast(&s.cmds, Mode::Auto);
        let want = resvg_render(&s.svg, w, h);
        let f = fidelity(&got.rgba, &want, w, Region::all(w, h));
        println!("coarse nebula {w}x{h}: {f}");
        assert_bar(&format!("coarse nebula {w}x{h}"), &f);
    }
}

/// Drawing the ops after the prefix band by band gives the same bytes as drawing them on the
/// whole canvas (stars across band and canvas edges, glows, grain): paths byte for byte.
#[test]
fn bands_draw_like_the_whole_canvas() {
    let (w, h) = (300u32, 190u32);
    let cmds = build(w, h, (0.0, 0.0), |b| {
        smooth_scene(b, w as f32, h as f32);
        stars(b, w as f32, h as f32);
    });
    // The nebula's stars and grain over its sky, haze and core (its gas, blurred under
    // `coarse::MIN_SIGMA` at this size, would send everything after it to the whole canvas).
    let parts = scenes::NebulaParts {
        haze: true,
        gas: false,
        core: true,
        stars: true,
        grain: true,
    };
    let s = scenes::nebula_violet_parts(1000, 800, parts);
    for cmds in [cmds, s.cmds] {
        // `Mode::Every`: the custom scene's noise layers on the cells, so the stars are the suffix.
        assert_eq!(
            plan_in(&cmds, Mode::Every).map(|p| p.1),
            Some(Suffix::Bands)
        );
        let bands = fast(&cmds, Mode::Every);
        let whole = fast(&cmds, Mode::Whole);
        let w = bands.width as usize;
        let f = fidelity(
            &bands.rgba,
            &whole.rgba,
            bands.width,
            Region::all(bands.width, bands.height),
        );
        let off: Vec<(usize, usize)> = bands
            .rgba
            .chunks(4)
            .zip(whole.rgba.chunks(4))
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .map(|(i, _)| (i % w, i / w))
            .collect();
        println!(
            "bands vs whole: {} pixels differ {:?}; {f}",
            off.len(),
            &off[..off.len().min(8)]
        );
        // Gradient shaders invert a transform that holds the band's row offset, so a glow can
        // round one level differently on a rare pixel; paths rasterise the same.
        assert!(
            f.max_err <= 1 && off.len() * 100_000 <= bands.rgba.len() / 4,
            "{f}"
        );
    }
}

/// What the coarse frame cannot represent goes to today's path: a scene that does not start
/// with a smooth op, or whose smooth start has nothing blurred, runs as today (same bytes);
/// unsmooth ops end the prefix and, when they cannot be drawn per band, run on the whole canvas.
#[test]
fn fallback_rule() {
    let (w, h) = (200u32, 140u32);
    let (wf, hf) = (w as f32, h as f32);
    // A smooth prefix with something blurred in it: the background and a wide haze.
    let bg = move |b: &mut SceneBuilder| {
        b.fill(rect(0.0, 0.0, wf, hf), solid(BG, 1.0), plain());
        b.group(
            GroupOpts {
                opacity: 0.4,
                blur: 20.0,
                ..GroupOpts::default()
            },
            None,
            |b| b.fill(circle(90.0, 70.0, 40.0), solid(0x6a2bd9, 1.0), plain()),
        );
    };
    let noise = move |b: &mut SceneBuilder, opts: NoiseLayersOpts| {
        b.noise_layers(opts, |b| {
            b.fill(circle(100.0, 70.0, 45.0), solid(0xffffff, 1.0), plain())
        })
    };
    // (name, scene, expected plan: None or (prefix, suffix))
    type Build = Box<dyn Fn(&mut SceneBuilder)>;
    type Case = (&'static str, Build, Option<(usize, Suffix)>);
    let cases: Vec<Case> = vec![
        (
            "stroke first",
            Box::new(move |b| {
                b.stroke(
                    rect(10.0, 10.0, 100.0, 60.0),
                    solid(0xffffff, 1.0),
                    StrokeStyle {
                        width: 3.0,
                        ..StrokeStyle::default()
                    },
                    plain(),
                );
                bg(b);
            }),
            None,
        ),
        (
            "rect not covering the canvas",
            Box::new(move |b| b.fill(rect(0.0, 0.0, wf, hf - 1.0), solid(BG, 1.0), plain())),
            None,
        ),
        (
            "fills only (nothing blurred to save)",
            Box::new(move |b| {
                b.fill(rect(0.0, 0.0, wf, hf), solid(BG, 1.0), plain());
                b.fill(circle(100.0, 70.0, 40.0), solid(0x6a2bd9, 1.0), plain());
            }),
            None,
        ),
        (
            "noise layer blurred under coarse::MIN_SIGMA",
            Box::new(move |b| {
                bg(b);
                let mut g = gas(wf, hf);
                g.layers[1].blur = 3.5;
                noise(b, g);
            }),
            Some((2, Suffix::Whole)),
        ),
        (
            "steep noise layer (noise layers stay off the cells)",
            Box::new(move |b| {
                bg(b);
                let mut g = gas(wf, hf);
                g.layers[1].matrix = tint_matrix(0xffffff, -8.0, -3.5, 0);
                g.layers[1].blur = 5.0;
                noise(b, g);
            }),
            Some((2, Suffix::Whole)),
        ),
        (
            "blurred group under coarse::MIN_SIGMA",
            Box::new(move |b| {
                bg(b);
                b.group(
                    GroupOpts {
                        blur: 3.0,
                        ..GroupOpts::default()
                    },
                    None,
                    |b| b.fill(circle(100.0, 70.0, 30.0), solid(0xe0459b, 1.0), plain()),
                );
            }),
            Some((2, Suffix::Whole)),
        ),
        (
            "noise layer blurred under 2",
            Box::new(move |b| {
                bg(b);
                let mut g = gas(wf, hf);
                g.layers[1].blur = 1.0;
                noise(b, g);
            }),
            Some((2, Suffix::Whole)),
        ),
        (
            "noise region cutting content inside the canvas",
            Box::new(move |b| {
                bg(b);
                let mut g = gas(wf, hf);
                g.region = region(70.0, 20.0, 100.0, 100.0);
                noise(b, g);
            }),
            Some((2, Suffix::Whole)),
        ),
        (
            "linearRGB noise",
            Box::new(move |b| {
                bg(b);
                noise(b, gas(wf, hf).tap(|g| g.color_space = ColorSpace::Linear));
            }),
            Some((2, Suffix::Whole)),
        ),
        (
            "small sharp glow",
            Box::new(move |b| {
                bg(b);
                glow(
                    b,
                    80.0,
                    60.0,
                    12.0,
                    &[
                        (0.0, 0xffffff, 0.9),
                        (0.12, 0xfff4e8, 0.35),
                        (1.0, 0xfff4e8, 0.0),
                    ],
                    0.7,
                );
            }),
            Some((2, Suffix::Bands)),
        ),
        (
            "solid circle",
            Box::new(move |b| {
                bg(b);
                b.fill(circle(100.0, 70.0, 40.0), solid(0x6a2bd9, 1.0), plain());
            }),
            Some((2, Suffix::Bands)),
        ),
        (
            "external after the prefix",
            Box::new(move |b| {
                bg(b);
                b.external(region(10.0, 10.0, 4.0, 4.0));
            }),
            Some((2, Suffix::Whole)),
        ),
        (
            "masked group with a hard mask after the prefix",
            Box::new(move |b| {
                bg(b);
                b.group(
                    GroupOpts::default(),
                    Some(&|m: &mut SceneBuilder| {
                        m.fill(rect(0.0, 0.0, 200.0, 140.0), solid(0xffffff, 1.0), plain());
                        m.fill(rect(50.0, 40.0, 60.0, 30.0), solid(0x000000, 1.0), plain());
                    }),
                    |b| b.fill(circle(100.0, 70.0, 2.0), solid(0xffffff, 1.0), plain()),
                );
            }),
            Some((2, Suffix::Whole)),
        ),
        (
            "blurred group cut at the canvas edge (cut strips)",
            Box::new(move |b| {
                bg(b);
                b.group(
                    GroupOpts {
                        blur: 6.0,
                        region: Some(region(0.0, 0.0, wf, hf)),
                        ..GroupOpts::default()
                    },
                    None,
                    |b| b.fill(circle(0.0, 70.0, 40.0), solid(0xe0459b, 1.0), plain()),
                );
            }),
            Some((2, Suffix::Whole)),
        ),
    ];
    let ext = vec![200u8; 4 * 4 * 4];
    let externals = [External {
        rgba: &ext,
        bounds: (10, 10, 4, 4),
    }];
    for (name, f, want) in cases {
        let cmds = build(w, h, (0.0, 0.0), |b| f(b));
        let plan = coarse::describe(&cmds).expect("decodes");
        assert_eq!(plan.map(|p| (p.prefix, p.suffix)), want, "{name}");
        coarse::set_mode(Mode::Auto);
        let got = render(&cmds, Quality::Fast, &externals).expect("renders");
        coarse::set_mode(Mode::Off);
        let today = render(&cmds, Quality::Fast, &externals).expect("renders");
        coarse::set_mode(Mode::Auto);
        if want.is_none() {
            assert!(got.rgba == today.rgba, "{name}: differs from today's Fast");
        } else {
            let f = fidelity(&got.rgba, &today.rgba, w, Region::all(w, h));
            assert!(f.psnr >= 50.0 && f.max_err <= 6, "{name}: {f}");
        }
    }
}

/// `render_png` in "speed" writes the rows straight into the PNG: byte for byte the PNG that
/// `encode_png` makes of `render`'s pixels, in every mode and for fallbacks.
#[test]
fn render_png_speed_equals_encode_of_render() {
    let s = scenes::nebula_violet(333, 190);
    let stroke_first = build(120, 80, (0.0, 0.0), |b| {
        b.stroke(
            rect(10.0, 10.0, 50.0, 30.0),
            solid(0xffffff, 1.0),
            StrokeStyle {
                width: 2.0,
                ..StrokeStyle::default()
            },
            plain(),
        );
    });
    for (cmds, w, h) in [(&s.cmds, 333, 190), (&stroke_first, 120, 80)] {
        for mode in [Mode::Auto, Mode::Whole, Mode::Off] {
            for q in [Quality::Fast, Quality::Exact] {
                for alpha in [false, true] {
                    for enc in [EncodeMode::Speed, EncodeMode::Small] {
                        coarse::set_mode(mode);
                        let img = render(cmds, q, &[]).expect("renders");
                        let png = render_png(cmds, q, &[], alpha, enc).expect("renders");
                        coarse::set_mode(Mode::Auto);
                        let want = encode_png(&img.rgba, w, h, alpha, enc).expect("encodes");
                        assert!(png == want, "{mode:?} {q:?} alpha {alpha} {enc:?}");
                    }
                }
            }
        }
    }
}

/// A crop of a coarse scene lines up with the same window of the full scene (cells anchored to
/// scene coordinates, computed one cell past the canvas).
#[test]
fn coarse_crop_lines_up_with_full_render() {
    let (w, h) = (320u32, 200u32);
    // `Mode::Every`: the noise layers on the cells too.
    let full = build(w, h, (0.0, 0.0), |b| smooth_scene(b, 320.0, 200.0));
    let full = fast(&full, Mode::Every);
    for (vx, vy, cw, ch) in [(37u32, 23u32, 140u32, 100u32), (64, 30, 101, 77)] {
        let crop = build(cw, ch, (vx as f32, vy as f32), |b| {
            smooth_scene(b, 320.0, 200.0)
        });
        let crop = fast(&crop, Mode::Every);
        let mut window = Vec::new();
        for y in vy..vy + ch {
            let i = ((y * w + vx) * 4) as usize;
            window.extend_from_slice(&full.rgba[i..i + (cw * 4) as usize]);
        }
        let f = fidelity(&crop.rgba, &window, cw, Region::all(cw, ch));
        println!("coarse crop {vx},{vy} {cw}x{ch} vs window: {f}");
        assert!(f.max_err <= 1, "crop does not line up: {f}");
    }
}

trait Tap: Sized {
    fn tap(mut self, f: impl FnOnce(&mut Self)) -> Self {
        f(&mut self);
        self
    }
}
impl Tap for NoiseLayersOpts {}

/// Pixels whose colour exceeds their alpha (not valid premultiplied RGBA).
fn over_alpha(rgba: &[u8]) -> usize {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[0] > p[3] || p[1] > p[3] || p[2] > p[3])
        .count()
}

/// On a transparent canvas the sharpen overshoots at soft edges; the output must stay valid
/// premultiplied RGBA (colour at most alpha), as `Image` promises and the suffix ops assume.
#[test]
fn coarse_output_on_a_transparent_canvas_is_premultiplied() {
    let (w, h) = (300u32, 200u32);
    let cmds = build(w, h, (0.0, 0.0), |b| {
        b.group(
            GroupOpts {
                blur: 12.0,
                color_space: ColorSpace::Srgb,
                ..GroupOpts::default()
            },
            None,
            |b| {
                for i in 0..10 {
                    let x = 20.0 + 26.0 * i as f32;
                    b.fill(
                        rect(x, 30.0, 2.0 + i as f32, 140.0),
                        solid(0xffe6cc, 1.0),
                        plain(),
                    );
                }
            },
        );
        let mut g = gas(w as f32, h as f32);
        g.layers = vec![NoiseLayer {
            source: 1,
            matrix: tint_matrix(0xffffff, -8.0, -3.5, 0),
            opacity: 0.9,
            blur: 6.0,
        }];
        b.noise_layers(g, |b| {
            b.fill(circle(150.0, 100.0, 70.0), solid(0xffffff, 1.0), plain())
        });
    });
    assert_eq!(
        plan_in(&cmds, Mode::Auto).map(|p| p.0),
        Some(1),
        "the group on the cells"
    );
    assert_eq!(plan_in(&cmds, Mode::Every).map(|p| p.0), Some(2), "both");
    for m in [Mode::Auto, Mode::Every] {
        assert_eq!(
            over_alpha(&fast(&cmds, m).rgba),
            0,
            "{m:?}: colour above alpha"
        );
    }
    assert_eq!(over_alpha(&fast(&cmds, Mode::Off).rgba), 0);
}

/// FNV-1a over the bytes.
fn fnv(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &v| {
        (h ^ u64::from(v)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Noise layers on the cells whose step-2 layers sit on the cells along x but half a cell off
/// along y (a view offset whole in x and fractional in y), so a target row interpolates two
/// grid rows while its columns copy grid columns. Fast (`Mode::Every`) gives round 7's bytes
/// (pinned at e160b50), as at whole and doubly fractional offsets and at a fractional x with a
/// whole y (pinned in round 9, the same at e160b50). Turbo gave the same until round 14, whose
/// fixed-point final pass (TC) and coarse blob mask (TN), and since round 20 U1 to Turbo's
/// fewer noise blur passes and step-4 filaments.
#[test]
fn cells_with_rows_off_the_grid_match_round_7() {
    let scene = |b: &mut SceneBuilder| {
        let (w, h) = (200.0, 150.0);
        b.fill(
            rect(-50.0, -50.0, w + 100.0, h + 100.0),
            solid(BG, 1.0),
            plain(),
        );
        let mut opts = gas(w, h);
        opts.layers[1].blur = 2.5;
        opts.region = region(-100.0, -100.0, w + 200.0, h + 200.0);
        b.noise_layers(opts, |b| {
            b.fill(
                circle(0.45 * w, 0.5 * h, 0.3 * h),
                solid(0xffffff, 1.0),
                plain(),
            );
        });
    };
    let pins: [((f32, f32), u64, u64); 4] = [
        ((12.0, 7.25), 0x4184f33c4b874d5a, 0xf6a7cefcbf7a1d49),
        ((12.0, 7.0), 0x127a25e4912f3a88, 0x5085671b92acb173),
        ((12.5, 7.25), 0x04ac4ae6a35b42fb, 0xd36d082ae9b12cc4),
        ((12.5, 7.0), 0x043c621f3d84a5ff, 0xc96931634a0114ff),
    ];
    let mut bad = Vec::new();
    for (view, fast_pin, turbo_pin) in pins {
        let cmds = build(200, 150, view, scene);
        assert_eq!(
            coarse::describe_for(&cmds, Quality::Turbo)
                .unwrap()
                .map(|p| p.prefix),
            Some(2),
            "{view:?}: the noise layers on the cells in Turbo"
        );
        let f = fnv(&fast(&cmds, Mode::Every).rgba);
        let t = fnv(&render(&cmds, Quality::Turbo, &[]).expect("renders").rgba);
        println!("{view:?}: fast {f:#018x} turbo {t:#018x}");
        if (f, t) != (fast_pin, turbo_pin) {
            bad.push(format!("{view:?}: fast {f:#018x} turbo {t:#018x}"));
        }
    }
    assert!(bad.is_empty(), "{bad:?}");
}
