//! The coarse frame's rule for blurred groups (`coarse::MIN_SIGMA`, 12 px) against resvg, over
//! the review's group contents (round 3 fix round 4): translucent and coloured bars, overlapping
//! translucent rects, a radial gradient with rotated ellipses, multi-colour ellipses, 1 px dots;
//! group opacity 0.3, 0.7 and 0.95, linearRGB, colour matrices (tint -3.2, saturation 1.8, alpha
//! 0.55, tint 2.4), three masks at group opacity 0.6 and a mask with a matrix, an outer opacity
//! group, a translated group, blurred groups nested at sigma, sigma / 2 and 2, and two painter
//! order scenes (translucent and gradient covers between blurred groups); with and without an
//! opaque background; at blurs 12, 13, 16, 24 and 40 (on the cells) and 10 and 11.9 (off them).
//!
//! Ruling R30: every case on the cells meets the bar wherever today's path does (no slack), with
//! at most 3 levels more max error, and, where it reads under 50 dB, at most 1.5 dB less; every
//! case off the cells comes out byte for byte as today. The sweep must put cases on the cells
//! (it cannot pass vacuously). `turbo_sweep_report` (ignored, run by name) measures
//! `Quality::Turbo` over the same cases: reported, not asserted.

mod common;
use common::{Region, TurboTally, fidelity, meets_bar, resvg_render};
use pigment_render::builder::SceneBuilder;
use pigment_render::cmd::*;
use pigment_render::coarse::{self, Mode};
use pigment_render::scenes::{Dual, DualPaint, blob_paint, rotate_about, tint_matrix};
use pigment_render::{Quality, render};

const W: u32 = 400;
const H: u32 = 260;

fn fast(cmds: &[u8], m: Mode) -> Vec<u8> {
    coarse::set_mode(m);
    let r = render(cmds, Quality::Fast, &[]).unwrap().rgba;
    coarse::set_mode(Mode::Auto);
    r
}

fn split(svg: &str) -> (String, String) {
    let d0 = svg.find("<defs>").map(|i| i + 6);
    let (defs, d1) = match d0 {
        Some(d0) => {
            let d1 = svg.find("</defs>").unwrap();
            (svg[d0..d1].to_string(), d1 + 7)
        }
        None => (String::new(), svg.find('>').unwrap() + 1),
    };
    let b1 = svg.rfind("</svg>").unwrap();
    (defs, svg[d1..b1].to_string())
}

fn pre(s: &str, p: &str) -> String {
    s.replace("id=\"", &format!("id=\"{p}"))
        .replace("url(#", &format!("url(#{p}"))
}

fn roomy() -> pigment_render::cmd::Region {
    pigment_render::cmd::Region {
        x: -80.0,
        y: -80.0,
        w: W as f32 + 160.0,
        h: H as f32 + 160.0,
    }
}

type Inner = Box<dyn Fn(&mut Dual)>;

#[derive(Clone, Copy)]
enum Mask {
    None,
    Blob,
    Offset,
    Half,
}

struct Blurred {
    blur: f32,
    opacity: f32,
    cs: ColorSpace,
    matrix: Option<[f32; 20]>,
    mask: Mask,
    /// A plain (no effect) group around it: opacity, translate.
    outer: Option<(f32, Option<[f32; 6]>)>,
    inner: Inner,
}

enum Item {
    Group(Blurred),
    Cover(DualPaint),
}

struct Scene {
    b: SceneBuilder,
    defs: String,
    body: String,
    n: usize,
}

impl Scene {
    fn new(bg: bool) -> Self {
        let mut s = Scene {
            b: SceneBuilder::new(W, H),
            defs: String::new(),
            body: String::new(),
            n: 0,
        };
        if bg {
            s.b.fill(
                Shape::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: W as f32,
                    h: H as f32,
                    rx: 0.0,
                },
                Paint::Solid([6.0 / 255.0, 4.0 / 255.0, 15.0 / 255.0, 1.0]),
                DrawOpts::default(),
            );
            s.body += &format!(r#"<rect width="{W}" height="{H}" fill="rgb(6,4,15)"/>"#);
        }
        s
    }

    fn cover(&mut self, p: &DualPaint) {
        self.n += 1;
        let mut d = Dual::new(W, H);
        d.rect(0.0, 0.0, W as f32, H as f32, p, 1.0);
        let s = d.finish();
        let (df, bd) = split(&s.svg);
        let p = format!("c{}", self.n);
        self.defs += &pre(&df, &p);
        self.body += &pre(&bd, &p);
        self.b.raw_ops(&s.cmds);
    }

    fn group(&mut self, g: &Blurred) {
        self.n += 1;
        let p = format!("q{}_", self.n);
        let mut d = Dual::new(W, H);
        (g.inner)(&mut d);
        let s = d.finish();
        let (idefs, ibody) = split(&s.svg);
        self.defs += &pre(&idefs, &p);
        let ibody = pre(&ibody, &p);
        let cs = if g.cs == ColorSpace::Srgb {
            "sRGB"
        } else {
            "linearRGB"
        };
        self.defs += &format!(
            r#"<filter id="{p}gf" filterUnits="userSpaceOnUse" x="-80" y="-80" width="{}" height="{}" color-interpolation-filters="{cs}">"#,
            W + 160,
            H + 160
        );
        if let Some(m) = g.matrix {
            let v: Vec<String> = m.iter().map(|x| x.to_string()).collect();
            self.defs += &format!(r#"<feColorMatrix type="matrix" values="{}"/>"#, v.join(" "));
        }
        self.defs += &format!(r#"<feGaussianBlur stdDeviation="{}"/></filter>"#, g.blur);
        let op = if g.opacity != 1.0 {
            format!(r#" opacity="{}""#, g.opacity)
        } else {
            String::new()
        };
        let mut svg_g = format!(r#"<g filter="url(#{p}gf)"{op}>{ibody}</g>"#);
        let opts = GroupOpts {
            blur: g.blur,
            opacity: g.opacity,
            color_space: g.cs,
            color_matrix: g.matrix,
            region: Some(roomy()),
            ..GroupOpts::default()
        };
        let mask_ops: Option<Vec<u8>> = match g.mask {
            Mask::None => None,
            m => {
                let mut md = Dual::new(W, H);
                let paint = match m {
                    Mask::Blob => blob_paint(),
                    Mask::Offset => DualPaint::RadialBox {
                        cx: 0.3,
                        cy: 0.6,
                        r: 0.6,
                        stops: vec![
                            (0.0, 0xffffff, 1.0),
                            (0.5, 0xffffff, 0.6),
                            (1.0, 0xffffff, 0.1),
                        ],
                    },
                    _ => DualPaint::Solid(0xffffff, 0.5),
                };
                md.rect(0.0, 0.0, W as f32, H as f32, &paint, 1.0);
                let ms = md.finish();
                let (mdefs, mbody) = split(&ms.svg);
                let mp = format!("m{}_", self.n);
                self.defs += &pre(&mdefs, &mp);
                self.defs += &format!(
                    r#"<mask id="{mp}mk" maskUnits="userSpaceOnUse" x="0" y="0" width="{W}" height="{H}">{}</mask>"#,
                    pre(&mbody, &mp)
                );
                svg_g = format!(r#"<g mask="url(#{mp}mk)">{svg_g}</g>"#);
                Some(ms.cmds)
            }
        };
        let cmds = s.cmds;
        let inner_group = |b: &mut SceneBuilder| match &mask_ops {
            Some(mc) => b.group(
                GroupOpts::default(),
                Some(&|mb: &mut SceneBuilder| mb.raw_ops(mc)),
                |b| b.group(opts, None, |b| b.raw_ops(&cmds)),
            ),
            None => b.group(opts, None, |b| b.raw_ops(&cmds)),
        };
        match g.outer {
            None => inner_group(&mut self.b),
            Some((oo, t)) => {
                let mut attr = String::new();
                if oo != 1.0 {
                    attr += &format!(r#" opacity="{oo}""#);
                }
                if let Some(m) = t {
                    attr += &format!(
                        r#" transform="matrix({} {} {} {} {} {})""#,
                        m[0], m[1], m[2], m[3], m[4], m[5]
                    );
                }
                svg_g = format!(r#"<g{attr}>{svg_g}</g>"#);
                self.b.group(
                    GroupOpts {
                        opacity: oo,
                        transform: t,
                        ..GroupOpts::default()
                    },
                    None,
                    |b| inner_group(b),
                );
            }
        }
        self.body += &svg_g;
    }

    fn finish(self) -> (Vec<u8>, String) {
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{W}" height="{H}" viewBox="0 0 {W} {H}"><defs>{}</defs>{}</svg>"#,
            self.defs, self.body
        );
        (self.b.finish(), svg)
    }
}

fn bars(d: &mut Dual, c: u32, a: f32) {
    let mut x = 30.0;
    for i in 0..12 {
        let w = 1.0 + i as f32;
        d.rect(x, 40.0, w, 180.0, &DualPaint::Solid(c, a), 1.0);
        x += w + 14.0;
    }
}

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
    d.ellipse(
        260.0,
        160.0,
        90.0,
        40.0,
        &DualPaint::Solid(0x30c0ff, 0.6),
        1.0,
        Some(rotate_about(30.0, 260.0, 160.0)),
    );
    bars(d, 0xffe0c0, 1.0);
}

fn rotated(d: &mut Dual) {
    for k in 0..8 {
        let cx = 40.0 + 45.0 * k as f32;
        d.ellipse(
            cx,
            130.0,
            30.0,
            4.0 + k as f32,
            &DualPaint::Solid([0xff3060, 0x40ff90, 0x3080ff][k % 3], 0.7),
            1.0,
            Some(rotate_about(17.0 * k as f32, cx, 130.0)),
        );
    }
    d.ellipse(
        200.0,
        60.0,
        120.0,
        30.0,
        &blob_paint(),
        0.8,
        Some(rotate_about(-25.0, 200.0, 60.0)),
    );
}

fn dots(d: &mut Dual) {
    let mut s = 12345u32;
    for _ in 0..300 {
        s = s.wrapping_mul(1664525).wrapping_add(1013904223);
        let x = (s >> 8) % W;
        s = s.wrapping_mul(1664525).wrapping_add(1013904223);
        let y = (s >> 8) % H;
        d.rect(
            x as f32,
            y as f32,
            1.0,
            1.0,
            &DualPaint::Solid(0xffffff, 1.0),
            1.0,
        );
    }
}

fn mixed(d: &mut Dual) {
    d.rect(
        20.0,
        20.0,
        160.0,
        100.0,
        &DualPaint::Solid(0xff2040, 0.6),
        1.0,
    );
    d.rect(
        100.0,
        60.0,
        160.0,
        120.0,
        &DualPaint::Solid(0x20ff60, 0.5),
        1.0,
    );
    d.rect(
        200.0,
        100.0,
        160.0,
        120.0,
        &DualPaint::Solid(0x2040ff, 0.7),
        1.0,
    );
    bars(d, 0xe0459b, 0.35);
}

fn sat_matrix() -> [f32; 20] {
    let s = 1.8f32;
    let (lr, lg, lb) = (0.2126 * (1.0 - s), 0.7152 * (1.0 - s), 0.0722 * (1.0 - s));
    [
        lr + s,
        lg,
        lb,
        0.0,
        0.0,
        lr,
        lg + s,
        lb,
        0.0,
        0.0,
        lr,
        lg,
        lb + s,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
        0.0,
    ]
}

fn half_alpha() -> [f32; 20] {
    let mut m = [0.0; 20];
    m[0] = 1.0;
    m[6] = 1.0;
    m[12] = 1.0;
    m[18] = 0.55;
    m
}

/// A named group content.
type Content = (&'static str, fn(&mut Dual));

fn contents() -> Vec<Content> {
    vec![
        ("pink bars a0.5", |d| bars(d, 0xe0459b, 0.5)),
        ("blue bars a0.3", |d| bars(d, 0x3080ff, 0.3)),
        ("mixed translucent", mixed),
        ("gradient+shapes rot", shapes),
        ("rotated ellipses", rotated),
        ("dots 1px", dots),
        ("white bars", |d| bars(d, 0xffffff, 1.0)),
    ]
}

fn cases(sigma: f32, bg: bool) -> Vec<(String, Vec<Item>)> {
    let mut out = Vec::new();
    let base = |inner: fn(&mut Dual)| Blurred {
        blur: sigma,
        opacity: 1.0,
        cs: ColorSpace::Srgb,
        matrix: None,
        mask: Mask::None,
        outer: None,
        inner: Box::new(inner),
    };
    for (cn, c) in contents() {
        for op in [0.3f32, 0.7, 0.95] {
            out.push((
                format!("{cn} gop {op}"),
                vec![Item::Group(Blurred {
                    opacity: op,
                    ..base(c)
                })],
            ));
        }
        out.push((
            format!("{cn} linear"),
            vec![Item::Group(Blurred {
                cs: ColorSpace::Linear,
                ..base(c)
            })],
        ));
        for (mn, m) in [
            ("tint -3.2", tint_matrix(0xe0459b, -3.2, -1.1, 0)),
            ("sat 1.8", sat_matrix()),
            ("alpha .55", half_alpha()),
            ("tint 2.4", tint_matrix(0x30c0ff, 2.4, 0.6, 1)),
        ] {
            out.push((
                format!("{cn} matrix {mn}"),
                vec![Item::Group(Blurred {
                    matrix: Some(m),
                    ..base(c)
                })],
            ));
        }
        for (mk, m) in [
            ("blob", Mask::Blob),
            ("offset", Mask::Offset),
            ("half", Mask::Half),
        ] {
            out.push((
                format!("{cn} mask {mk} gop .6"),
                vec![Item::Group(Blurred {
                    mask: m,
                    opacity: 0.6,
                    ..base(c)
                })],
            ));
        }
        out.push((
            format!("{cn} mask blob + matrix sat"),
            vec![Item::Group(Blurred {
                mask: Mask::Blob,
                matrix: Some(sat_matrix()),
                ..base(c)
            })],
        ));
        out.push((
            format!("{cn} outer op .6"),
            vec![Item::Group(Blurred {
                outer: Some((0.6, None)),
                ..base(c)
            })],
        ));
        out.push((
            format!("{cn} outer translate .5,.25"),
            vec![Item::Group(Blurred {
                outer: Some((1.0, Some([1.0, 0.0, 0.0, 1.0, 0.5, 0.25]))),
                ..base(c)
            })],
        ));
        // Nested blurred groups: inner sigma = sigma, sigma/2, 2.
        for (nn, ib) in [("same", sigma), ("half", sigma / 2.0), ("2", 2.0)] {
            let inner_c = c;
            let f: Inner = Box::new(move |d: &mut Dual| {
                d.blur_group(0.8, ib, roomy(), ColorSpace::Srgb, inner_c)
            });
            out.push((
                format!("{cn} nested {nn} gop .7"),
                vec![Item::Group(Blurred {
                    opacity: 0.7,
                    inner: f,
                    ..base(c)
                })],
            ));
        }
    }
    // Order across flushes: group, translucent cover, group, gradient cover, group.
    out.push((
        "order: grp/cover/grp/grad/grp".into(),
        vec![
            Item::Group(Blurred {
                opacity: 0.8,
                ..base(mixed)
            }),
            Item::Cover(DualPaint::Solid(0x3040a0, 0.35)),
            Item::Group(Blurred {
                matrix: Some(sat_matrix()),
                ..base(shapes)
            }),
            Item::Cover(blob_paint()),
            Item::Group(Blurred {
                opacity: 0.5,
                ..base(|d| bars(d, 0xe0459b, 1.0))
            }),
        ],
    ));
    out.push((
        "order: flat white grp, cover 0.5, flat pink grp".into(),
        vec![
            Item::Group(base(|d| bars(d, 0xffffff, 1.0))),
            Item::Cover(DualPaint::Solid(0x101020, 0.5)),
            Item::Group(Blurred {
                opacity: 0.9,
                ..base(|d| bars(d, 0xe0459b, 1.0))
            }),
            Item::Cover(DualPaint::Solid(0xffd0a0, 0.15)),
        ],
    ));
    let _ = bg;
    out
}

const SIGMAS: [f32; 7] = [10.0, 11.9, 12.0, 13.0, 16.0, 24.0, 40.0];

/// Every case of the sweep: (sigma, id, command buffer, SVG).
fn sweep() -> Vec<(f32, String, Vec<u8>, String)> {
    let mut out = Vec::new();
    for sigma in SIGMAS {
        for bg in [true, false] {
            for (name, items) in cases(sigma, bg) {
                let mut s = Scene::new(bg);
                for it in &items {
                    match it {
                        Item::Group(g) => s.group(g),
                        Item::Cover(p) => s.cover(p),
                    }
                }
                let (cmds, svg) = s.finish();
                out.push((sigma, format!("sigma {sigma} bg {bg} {name}"), cmds, svg));
            }
        }
    }
    out
}

#[test]
fn coarse_groups_hold_the_bar() {
    let all = Region::all(W, H);
    let (mut n, mut adm, mut bad) = (0, 0, Vec::new());
    for (sigma, id, cmds, svg) in sweep() {
        n += 1;
        let admitted = coarse::describe(&cmds)
            .unwrap()
            .is_some_and(|p| p.prefix == p.ops);
        // Under the limit nothing goes to the cells (above it, Fast's own grid rule can still
        // keep a group off them, e.g. non-flat content in linearRGB).
        assert!(
            !admitted || sigma >= coarse::MIN_SIGMA,
            "{id}: on the cells"
        );
        let today = fast(&cmds, Mode::Off);
        let got = fast(&cmds, Mode::Auto);
        if !admitted {
            if got != today {
                bad.push(format!("{id}: off the cells but not today's bytes"));
            }
            continue;
        }
        adm += 1;
        let want = resvg_render(&svg, W, H);
        let (a, o) = (
            fidelity(&got, &want, W, all),
            fidelity(&today, &want, W, all),
        );
        let close = a.max_err <= o.max_err + 3 && (a.psnr >= 50.0 || a.psnr >= o.psnr - 1.5);
        if (meets_bar(&o) && !meets_bar(&a)) || !close {
            bad.push(format!("{id}: cells {a} | today {o}"));
        }
    }
    println!("{n} cases, {adm} on the cells");
    // Not vacuous: the sweep really puts cases on the cells.
    assert!(adm > 0, "the rule admits nothing");
    assert!(bad.is_empty(), "{} cases:\n{}", bad.len(), bad.join("\n"));
}

/// Turbo over the sweep (Task 11 round 4): reported only (`--ignored --nocapture`). Turbo's
/// group rule is Fast's, and these cases hold no top-level noise layers.
#[test]
#[ignore]
fn turbo_sweep_report() {
    let all = Region::all(W, H);
    let mut t = TurboTally::new();
    for (_, id, cmds, svg) in sweep() {
        t.cases += 1;
        let got = render(&cmds, Quality::Turbo, &[]).unwrap().rgba;
        let admitted = coarse::describe_for(&cmds, Quality::Turbo)
            .unwrap()
            .is_some_and(|p| p.prefix == p.ops);
        if !admitted {
            t.not_fast += usize::from(got != fast(&cmds, Mode::Auto));
            continue;
        }
        let want = resvg_render(&svg, W, H);
        let today = fast(&cmds, Mode::Off);
        t.admit(
            &id,
            &fidelity(&got, &want, W, all),
            &fidelity(&today, &want, W, all),
        );
    }
    t.print("coarse_rule_groups Turbo");
}
