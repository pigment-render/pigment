//! The coarse frame's admission rule for blurred content (blurred groups from
//! `coarse::MIN_SIGMA`, noise layers never), measured against resvg.
//!
//! The sweep: thresholded noise (one turbulence source, eight colour matrices including
//! multi-channel ones and the gain-4 boundary, two cuts, five base frequencies from 0.003, two
//! layer and op opacities), a nebula-like op (fractal and turbulence sources, four layers with
//! blurs of 1 to 4.8 sigma), and blurred groups of hard-edged bars (sRGB and linearRGB), each with
//! and without an opaque background, over blurs from 2 to 12 px.
//!
//! `coarse_rule_holds_the_bar` holds the rule to: every case the rule sends to the cells meets the
//! bar wherever today's full-resolution path does, and loses at most a little against it; every
//! case it keeps off the cells comes out byte for byte as today. `coarse_rule_report` prints the
//! table for every blur and both final-pass filters, with every blur admitted
//! (`coarse::Mode::Every`), which is what the limits were read from.

mod common;
use common::{Fidelity, Region, fidelity, meets_bar, resvg_render, svg};
use pigment_render::builder::SceneBuilder;
use pigment_render::cmd::*;
use pigment_render::coarse::{self, Filter, Mode};
use pigment_render::scenes::{Dual, DualPaint, Scene, tint_matrix};
use pigment_render::{Quality, render};

const W: u32 = 400;
const H: u32 = 260;

const SIGMAS: [f32; 9] = [2.0, 2.5, 3.0, 3.5, 4.0, 5.0, 6.0, 8.0, 12.0];
const FREQS: [f32; 5] = [0.003, 0.005, 0.01, 0.02, 0.04];

fn fast(cmds: &[u8], m: Mode, f: Filter) -> Vec<u8> {
    coarse::set_mode(m);
    coarse::set_filter(f);
    let r = render(cmds, Quality::Fast, &[]).unwrap().rgba;
    coarse::set_mode(Mode::Auto);
    coarse::set_filter(Filter::default());
    r
}

/// A matrix giving white (or `rgb`) whose alpha row is `alpha` (four noise coefficients, then
/// the constant).
fn alpha_row(rgb: u32, alpha: [f32; 5]) -> [f32; 20] {
    let mut m = tint_matrix(rgb, 0.0, 0.0, 0);
    m[15..20].copy_from_slice(&alpha);
    m
}

fn matrices() -> Vec<(&'static str, [f32; 20])> {
    vec![
        ("tint -3.2 cut -1.1", tint_matrix(0xe0459b, -3.2, -1.1, 0)),
        ("tint -3.2 cut -0.7", tint_matrix(0xe0459b, -3.2, -0.7, 0)),
        ("tint 2.4 cut 0.6", tint_matrix(0x30c0ff, 2.4, 0.6, 1)),
        ("tint -4 cut -1.4", tint_matrix(0xffffff, -4.0, -1.4, 1)),
        ("tint -8 cut -3.5", tint_matrix(0xffffff, -8.0, -3.5, 0)),
        ("alpha 20 cut 10", tint_matrix(0xffffff, 20.0, 10.0, 3)),
        (
            "rgb -2.6 x3 + 3.9",
            alpha_row(0xffffff, [-2.6, -2.6, -2.6, 0.0, 3.9]),
        ),
        (
            "rg 1 + 1 - 0.6",
            alpha_row(0xc070ff, [1.0, 1.0, 0.0, 0.0, -0.6]),
        ),
    ]
}

fn background(d: &mut Dual) {
    d.rect(
        0.0,
        0.0,
        W as f32,
        H as f32,
        &DualPaint::Solid(0x06040f, 1.0),
        1.0,
    );
}

fn whole() -> pigment_render::cmd::Region {
    pigment_render::cmd::Region {
        x: 0.0,
        y: 0.0,
        w: W as f32,
        h: H as f32,
    }
}

fn source(kind: NoiseKind, freq: f32, octaves: u32, seed: i32) -> NoiseSource {
    NoiseSource {
        kind,
        base_frequency: [freq, freq],
        octaves,
        seed,
        stitch: false,
    }
}

/// Noise layers over the whole canvas, drawn through a white rect.
fn noise(bg: bool, sources: Vec<NoiseSource>, layers: Vec<NoiseLayer>, opacity: f32) -> Scene {
    let mut d = Dual::new(W, H);
    if bg {
        background(&mut d);
    }
    let opts = NoiseLayersOpts {
        sources,
        layers,
        region: whole(),
        color_space: ColorSpace::Srgb,
        opacity,
    };
    d.noise_layers(opts, |d| {
        d.rect(
            0.0,
            0.0,
            W as f32,
            H as f32,
            &DualPaint::Solid(0xffffff, 1.0),
            1.0,
        )
    });
    d.finish()
}

/// A blurred group of hard-edged bars, `min_w` to `min_w + 11` px wide.
fn bars(bg: bool, cs: ColorSpace, blur: f32, min_w: f32, rgb: [u8; 3]) -> (Vec<u8>, String) {
    let mut b = SceneBuilder::new(W, H);
    let mut body = String::new();
    if bg {
        let c = Paint::Solid([6.0 / 255.0, 4.0 / 255.0, 15.0 / 255.0, 1.0]);
        let r = Shape::Rect {
            x: 0.0,
            y: 0.0,
            w: W as f32,
            h: H as f32,
            rx: 0.0,
        };
        b.fill(r, c, DrawOpts::default());
        body += &format!(r#"<rect width="{W}" height="{H}" fill="rgb(6,4,15)"/>"#);
    }
    let csn = if cs == ColorSpace::Srgb {
        "sRGB"
    } else {
        "linearRGB"
    };
    body += &format!(
        r#"<filter id="f" x="-50%" y="-50%" width="200%" height="200%" color-interpolation-filters="{csn}"><feGaussianBlur stdDeviation="{blur}"/></filter><g filter="url(#f)">"#
    );
    let gopts = GroupOpts {
        blur,
        color_space: cs,
        ..GroupOpts::default()
    };
    let c = rgb.map(|v| f32::from(v) / 255.0);
    b.group(gopts, None, |b| {
        let mut x = 30.0;
        for i in 0..12 {
            let w = min_w + i as f32;
            let r = Shape::Rect {
                x,
                y: 40.0,
                w,
                h: 180.0,
                rx: 0.0,
            };
            b.fill(
                r,
                Paint::Solid([c[0], c[1], c[2], 1.0]),
                DrawOpts::default(),
            );
            x += w + 14.0;
        }
    });
    let mut x = 30.0;
    let [r, g, bl] = rgb;
    for i in 0..12 {
        let w = min_w + i as f32;
        body +=
            &format!(r#"<rect x="{x}" y="40" width="{w}" height="180" fill="rgb({r},{g},{bl})"/>"#);
        x += w + 14.0;
    }
    body += "</g>";
    (b.finish(), svg(W, H, &body))
}

struct Case {
    name: String,
    sigma: f32,
    cmds: Vec<u8>,
    want: Vec<u8>,
}

fn cases() -> Vec<Case> {
    let mut out = Vec::new();
    for &sigma in &SIGMAS {
        for bg in [true, false] {
            for &freq in &FREQS {
                for (mn, m) in matrices() {
                    for (lo, oo) in [(0.9f32, 1.0f32), (0.4, 0.6)] {
                        let layer = NoiseLayer {
                            source: 0,
                            matrix: m,
                            opacity: lo,
                            blur: sigma,
                        };
                        let src = source(NoiseKind::Turbulence, freq, 4, 29);
                        let s = noise(bg, vec![src], vec![layer], oo);
                        out.push(Case {
                            name: format!("noise bg {bg} f {freq} {mn} op {lo}/{oo}"),
                            sigma,
                            want: resvg_render(&s.svg, W, H),
                            cmds: s.cmds,
                        });
                    }
                }
                // Nebula-like: two sources, four layers.
                let l = |source, m, opacity, k: f32| NoiseLayer {
                    source,
                    matrix: m,
                    opacity,
                    blur: k * sigma,
                };
                let layers = vec![
                    l(0, tint_matrix(0x6a2bd9, 2.4, 0.6, 0), 0.9, 3.2),
                    l(1, tint_matrix(0xe0459b, -3.2, -0.95, 0), 0.7, 1.0),
                    l(1, tint_matrix(0xf0b0d0, -4.0, -0.7, 1), 0.7, 1.0),
                    l(0, tint_matrix(0x030209, 4.0, 2.1, 2), 0.75, 4.8),
                ];
                let srcs = vec![
                    source(NoiseKind::FractalNoise, freq * 0.9, 2, 11),
                    source(NoiseKind::Turbulence, freq * 1.1, 4, 29),
                ];
                let s = noise(bg, srcs, layers, 1.0);
                out.push(Case {
                    name: format!("nebula-like bg {bg} f {freq}"),
                    sigma,
                    want: resvg_render(&s.svg, W, H),
                    cmds: s.cmds,
                });
            }
            for (cs, min_w, rgb) in [
                (ColorSpace::Srgb, 1.0, [255, 255, 255]),
                (ColorSpace::Srgb, 6.0, [255, 230, 204]),
                (ColorSpace::Linear, 6.0, [255, 255, 255]),
            ] {
                let (cmds, body) = bars(bg, cs, sigma, min_w, rgb);
                out.push(Case {
                    name: format!("bars bg {bg} {cs:?} from {min_w} px"),
                    sigma,
                    want: resvg_render(&body, W, H),
                    cmds,
                });
            }
        }
    }
    out
}

/// Whether every op (the blurred one is last) is in the cells' prefix.
fn in_prefix(cmds: &[u8]) -> bool {
    coarse::describe(cmds)
        .unwrap()
        .is_some_and(|p| p.prefix == p.ops)
}

fn verdict(f: &Fidelity) -> &'static str {
    if meets_bar(f) { "meets " } else { "MISSES" }
}

#[test]
#[ignore]
fn coarse_rule_report() {
    let all = Region::all(W, H);
    for c in cases() {
        let off = fidelity(
            &fast(&c.cmds, Mode::Off, Filter::default()),
            &c.want,
            W,
            all,
        );
        let rule = in_prefix(&c.cmds);
        let mut line = format!(
            "sigma {:>4} | {:<44} | rule {:<5} | off {} {off}",
            c.sigma,
            c.name,
            rule,
            verdict(&off)
        );
        for f in [Filter::SharpBilinear, Filter::CatmullRom] {
            let got = fidelity(&fast(&c.cmds, Mode::Every, f), &c.want, W, all);
            line += &format!(" | {f:?} {} {got}", verdict(&got));
        }
        println!("{line}");
    }
}

#[test]
fn coarse_rule_holds_the_bar() {
    let all = Region::all(W, H);
    let cases = cases();
    let (mut admitted, mut bad) = (0, Vec::new());
    for c in &cases {
        let id = format!("sigma {} {}", c.sigma, c.name);
        let today = fast(&c.cmds, Mode::Off, Filter::default());
        let got = fast(&c.cmds, Mode::Auto, Filter::default());
        if !in_prefix(&c.cmds) {
            if got != today {
                bad.push(format!("{id}: off the cells but not today's bytes"));
            }
            continue;
        }
        admitted += 1;
        let (a, o) = (
            fidelity(&got, &c.want, W, all),
            fidelity(&today, &c.want, W, all),
        );
        // Where today's path meets the bar the cells meet it too, and they lose little anywhere.
        let close = a.max_err <= o.max_err + 3 && a.psnr >= o.psnr - 1.5;
        if (meets_bar(&o) && !meets_bar(&a)) || !close {
            bad.push(format!("{id}: cells {a} | today {o}"));
        }
    }
    println!("{admitted} of {} cases on the cells", cases.len());
    assert!(admitted > 0, "the rule admits nothing");
    assert!(bad.is_empty(), "{} cases:\n{}", bad.len(), bad.join("\n"));
}
