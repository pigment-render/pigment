//! The coarse frame's admission rule for blurred content (blurred groups from
//! `coarse::MIN_SIGMA`; noise layers never), measured against resvg on float cells.
//!
//! The sweep, each case with and without an opaque background, over blurs from 2 to 24 px:
//! - thresholded noise: one turbulence source, eight colour matrices (multi-channel ones, the
//!   gain-4 boundary, gain 20), two cuts, base frequencies 0.003, 0.01 and 0.04, layer and op
//!   opacities 0.9 / 1 and 0.4 / 0.6;
//! - a nebula-like op: fractal and turbulence sources, four layers blurred 1 to 4.8 sigma;
//! - blurred groups: opaque and translucent bars in three colours at group opacities 0.5 and 0.9,
//!   a gradient with an ellipse and bars, colour matrices on the group (over a gradient and bars,
//!   and over noise), noise layers inside the group, dark translucent bars in linearRGB, a soft
//!   mask over the blurred group, and a blurred group nested in another.
//!
//! `coarse_rule_holds_the_bar` holds the rule to: every case the rule sends to the cells meets the
//! bar wherever today's full-resolution path does (no slack) and loses little against it (max
//! error at most 3 more and, where it reads under 50 dB, PSNR at most 1.5 dB less: ruling R30);
//! every case it keeps off the cells comes out
//! byte for byte as today. `coarse_rule_report` prints every case with every blur admitted
//! (`coarse::Mode::Every`), which is what the limits were read from. `turbo_sweep_report`
//! (ignored, run by name) measures `Quality::Turbo` over the same cases: reported, not asserted.

mod common;
use common::{Fidelity, Region, TurboTally, fidelity, meets_bar, resvg_render};
use pigment_render::builder::SceneBuilder;
use pigment_render::cmd::*;
use pigment_render::coarse::{self, Mode};
use pigment_render::scenes::{Dual, DualPaint, Scene, blob_paint, tint_matrix};
use pigment_render::{Quality, render};

const W: u32 = 400;
const H: u32 = 260;

const SIGMAS: [f32; 11] = [2.0, 3.0, 4.0, 5.0, 5.5, 6.0, 7.0, 8.0, 12.0, 16.0, 24.0];
const FREQS: [f32; 3] = [0.003, 0.01, 0.04];

fn fast(cmds: &[u8], m: Mode) -> Vec<u8> {
    coarse::set_mode(m);
    let r = render(cmds, Quality::Fast, &[]).unwrap().rgba;
    coarse::set_mode(Mode::Auto);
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

/// The `<defs>` and body of a finished scene's SVG.
fn split(svg: &str) -> (String, String) {
    let d0 = svg.find("<defs>").unwrap() + 6;
    let d1 = svg.find("</defs>").unwrap();
    let b1 = svg.rfind("</svg>").unwrap();
    (svg[d0..d1].to_string(), svg[d1 + 7..b1].to_string())
}

/// The canvas plus 80 px each side: a group region that cuts nothing.
fn roomy() -> pigment_render::cmd::Region {
    pigment_render::cmd::Region {
        x: -80.0,
        y: -80.0,
        w: W as f32 + 160.0,
        h: H as f32 + 160.0,
    }
}

/// Bars 1 to 12 px wide in `c` at alpha `a`.
fn bars(d: &mut Dual, c: u32, a: f32) {
    let mut x = 30.0;
    for i in 0..12 {
        let w = 1.0 + i as f32;
        d.rect(x, 40.0, w, 180.0, &DualPaint::Solid(c, a), 1.0);
        x += w + 14.0;
    }
}

/// A gradient, an ellipse and bars.
fn shapes(d: &mut Dual) {
    d.rect(0.0, 0.0, W as f32, H as f32, &blob_paint(), 1.0);
    d.ellipse(
        120.0,
        100.0,
        70.0,
        50.0,
        &DualPaint::Solid(0xe0459b, 0.8),
        1.0,
        None,
    );
    bars(d, 0xffe0c0, 1.0);
}

/// One noise layer over the canvas, inside a group.
fn noise_in(d: &mut Dual, m: [f32; 20], freq: f32, blur: f32) {
    let opts = NoiseLayersOpts {
        sources: vec![source(NoiseKind::Turbulence, freq, 4, 29)],
        layers: vec![NoiseLayer {
            source: 0,
            matrix: m,
            opacity: 0.9,
            blur,
        }],
        region: whole(),
        color_space: ColorSpace::Srgb,
        opacity: 1.0,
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
}

/// The background (when `bg`), then a group (`opts`, its blur and colour matrix as a filter)
/// holding `inner`, under a soft mask when `masked`.
fn group_case(
    bg: bool,
    opts: GroupOpts,
    masked: bool,
    inner: impl FnOnce(&mut Dual),
) -> (Vec<u8>, String) {
    let mut d = Dual::new(W, H);
    inner(&mut d);
    let s = d.finish();
    let (idefs, ibody) = split(&s.svg);
    let mut b = SceneBuilder::new(W, H);
    let mut body = String::new();
    let mut defs = idefs;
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
    let cs = if opts.color_space == ColorSpace::Srgb {
        "sRGB"
    } else {
        "linearRGB"
    };
    defs += &format!(
        r#"<filter id="gf" filterUnits="userSpaceOnUse" x="-80" y="-80" width="{}" height="{}" color-interpolation-filters="{cs}">"#,
        W + 160,
        H + 160
    );
    if let Some(m) = opts.color_matrix {
        let v: Vec<String> = m.iter().map(|x| x.to_string()).collect();
        defs += &format!(r#"<feColorMatrix type="matrix" values="{}"/>"#, v.join(" "));
    }
    defs += &format!(r#"<feGaussianBlur stdDeviation="{}"/></filter>"#, opts.blur);
    let op = if opts.opacity != 1.0 {
        format!(r#" opacity="{}""#, opts.opacity)
    } else {
        String::new()
    };
    let g = format!(r#"<g filter="url(#gf)"{op}>{ibody}</g>"#);
    let o = GroupOpts {
        region: Some(roomy()),
        ..opts
    };
    if masked {
        let mut m = Dual::new(W, H);
        m.rect(0.0, 0.0, W as f32, H as f32, &blob_paint(), 1.0);
        let ms = m.finish();
        let (mdefs, mbody) = split(&ms.svg);
        defs += &mdefs;
        defs += &format!(
            r#"<mask id="mk" maskUnits="userSpaceOnUse" x="0" y="0" width="{W}" height="{H}">{mbody}</mask>"#
        );
        body += &format!(r#"<g mask="url(#mk)">{g}</g>"#);
        b.group(
            GroupOpts::default(),
            Some(&|mb: &mut SceneBuilder| mb.raw_ops(&ms.cmds)),
            |b| b.group(o, None, |b| b.raw_ops(&s.cmds)),
        );
    } else {
        body += &g;
        b.group(o, None, |b| b.raw_ops(&s.cmds));
    }
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{W}" height="{H}" viewBox="0 0 {W} {H}"><defs>{defs}</defs>{body}</svg>"#
    );
    (b.finish(), svg)
}

type Inner = Box<dyn Fn(&mut Dual)>;

/// (name, group opacity, colour space, colour matrix, masked, contents).
type GroupCase = (String, f32, ColorSpace, Option<[f32; 20]>, bool, Inner);

/// The group contents of the sweep: (name, group opacity, colour space, colour matrix, masked,
/// contents).
fn groups(sigma: f32) -> Vec<GroupCase> {
    let srgb = ColorSpace::Srgb;
    let mut out: Vec<GroupCase> = Vec::new();
    for (cn, c) in [
        ("white", 0xffffffu32),
        ("cream", 0xffe6cc),
        ("pink", 0xe0459b),
    ] {
        for op in [0.5f32, 0.9] {
            let f: Inner = Box::new(move |d| bars(d, c, 1.0));
            out.push((format!("bars {cn} group op {op}"), op, srgb, None, false, f));
        }
    }
    for a in [0.4f32, 0.9] {
        let f: Inner = Box::new(move |d| bars(d, 0xffffff, a));
        out.push((format!("bars alpha {a}"), 1.0, srgb, None, false, f));
    }
    out.push((
        "gradient, ellipse, bars op 0.9".into(),
        0.9,
        srgb,
        None,
        false,
        Box::new(shapes),
    ));
    let a20 = tint_matrix(0xffffff, 20.0, 10.0, 3);
    let f: Inner = Box::new(|d| {
        d.rect(0.0, 0.0, W as f32, H as f32, &blob_paint(), 1.0);
        bars(d, 0xffffff, 1.0);
    });
    out.push((
        "matrix alpha 20 on gradient and bars".into(),
        1.0,
        srgb,
        Some(a20),
        false,
        f,
    ));
    let ident = tint_matrix(0, 0.0, 0.0, 0).map(|_| 0.0);
    let mut ident = ident;
    for k in 0..4 {
        ident[k * 6] = 1.0;
    }
    let f: Inner = Box::new(move |d| noise_in(d, ident, 0.01, 0.5));
    let m = tint_matrix(0xe0459b, -3.2, -1.1, 0);
    out.push(("matrix -3.2 on noise".into(), 1.0, srgb, Some(m), false, f));
    let f: Inner = Box::new(|d| noise_in(d, tint_matrix(0xffffff, -4.0, -1.4, 1), 0.01, 0.5));
    out.push(("noise -4 inside".into(), 1.0, srgb, None, false, f));
    let f: Inner = Box::new(|d| noise_in(d, tint_matrix(0x30c0ff, 2.4, 0.6, 1), 0.04, 2.0));
    out.push(("noise 2.4 inside".into(), 1.0, srgb, None, false, f));
    let f: Inner = Box::new(|d| bars(d, 0x203040, 0.5));
    out.push((
        "dark bars alpha 0.5".into(),
        1.0,
        ColorSpace::Linear,
        None,
        false,
        f,
    ));
    out.push((
        "masked gradient, ellipse, bars".into(),
        1.0,
        srgb,
        None,
        true,
        Box::new(shapes),
    ));
    let inner_blur = (sigma / 2.0).max(2.0);
    let f: Inner = Box::new(move |d| {
        d.blur_group(1.0, inner_blur, roomy(), ColorSpace::Srgb, |d| {
            bars(d, 0xffffff, 1.0)
        })
    });
    out.push(("nested blurred bars".into(), 1.0, srgb, None, false, f));
    out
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
            for (name, op, cs, matrix, masked, inner) in groups(sigma) {
                let opts = GroupOpts {
                    blur: sigma,
                    opacity: op,
                    color_space: cs,
                    color_matrix: matrix,
                    ..GroupOpts::default()
                };
                let (cmds, svg) = group_case(bg, opts, masked, |d| inner(d));
                out.push(Case {
                    name: format!("group bg {bg} {name}"),
                    sigma,
                    want: resvg_render(&svg, W, H),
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
        let off = fidelity(&fast(&c.cmds, Mode::Off), &c.want, W, all);
        let rule = in_prefix(&c.cmds);
        let mut line = format!(
            "sigma {:>4} | {:<44} | rule {:<5} | off {} {off}",
            c.sigma,
            c.name,
            rule,
            verdict(&off)
        );
        let got = fidelity(&fast(&c.cmds, Mode::Every), &c.want, W, all);
        line += &format!(" | cells {} {got}", verdict(&got));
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
        let today = fast(&c.cmds, Mode::Off);
        let got = fast(&c.cmds, Mode::Auto);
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
        // Ruling R30: the dB clause only where the cells read under 50 dB.
        let close = a.max_err <= o.max_err + 3 && (a.psnr >= 50.0 || a.psnr >= o.psnr - 1.5);
        if (meets_bar(&o) && !meets_bar(&a)) || !close {
            bad.push(format!("{id}: cells {a} | today {o}"));
        }
    }
    println!("{admitted} of {} cases on the cells", cases.len());
    assert!(admitted > 0, "the rule admits nothing");
    assert!(bad.is_empty(), "{} cases:\n{}", bad.len(), bad.join("\n"));
}

/// Turbo over the sweep (Task 11 round 4): how many cases it puts on the cells and how they read
/// against resvg. Reported only (`--ignored --nocapture`); Turbo is not held to today's path.
#[test]
#[ignore]
fn turbo_sweep_report() {
    let all = Region::all(W, H);
    let mut t = TurboTally::new();
    for c in cases() {
        t.cases += 1;
        let id = format!("sigma {} {}", c.sigma, c.name);
        let got = render(&c.cmds, Quality::Turbo, &[]).unwrap().rgba;
        let admitted = coarse::describe_for(&c.cmds, Quality::Turbo)
            .unwrap()
            .is_some_and(|p| p.prefix == p.ops);
        if !admitted {
            t.not_fast += usize::from(got != fast(&c.cmds, Mode::Auto));
            continue;
        }
        let today = fast(&c.cmds, Mode::Off);
        t.admit(
            &id,
            &fidelity(&got, &c.want, W, all),
            &fidelity(&today, &c.want, W, all),
        );
    }
    t.print("coarse_rule Turbo");
}
