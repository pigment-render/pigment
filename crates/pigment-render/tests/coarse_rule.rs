//! The coarse frame's admission rule for blurred content (`coarse::MIN_SIGMA`,
//! `MIN_SIGMA_STEEP`, `STEEP_GAIN`), measured against resvg: thresholded noise (four frequencies,
//! four colour matrices) and blurred groups of hard-edged bars, with and without an opaque
//! background, over a range of blurs. Content the rule sends to the cells must stay close to
//! today's full-resolution path; content it keeps off them must come out byte for byte as today.
//!
//! Measured before the rule (every blur from 2 on the cells), the cells against today's path:
//! blur 2 to 3.5 lost up to 20 levels of max error and 10 dB; from 4 at most 4 levels and
//! 1.8 dB, except a gain of 8 at blur 5 (1.1% within 4 levels lost, a pass turned into a miss),
//! hence the steeper limit for steep matrices. `coarse_rule_report` prints the table.
mod common;
use common::{Fidelity, Region, fidelity, meets_bar, resvg_render, svg};
use pigment_render::builder::SceneBuilder;
use pigment_render::cmd::*;
use pigment_render::coarse::{self, Mode};
use pigment_render::scenes::{Dual, DualPaint, Scene, tint_matrix};
use pigment_render::{Quality, render};

const W: u32 = 400;
const H: u32 = 260;

fn fast(cmds: &[u8], m: Mode) -> Vec<u8> {
    coarse::set_mode(m);
    let r = render(cmds, Quality::Fast, &[]).unwrap().rgba;
    coarse::set_mode(Mode::Auto);
    r
}

/// One thresholded noise layer over the whole canvas.
fn noise(bg: bool, freq: f32, matrix: [f32; 20], blur: f32) -> Scene {
    let mut d = Dual::new(W, H);
    if bg {
        d.rect(
            0.0,
            0.0,
            W as f32,
            H as f32,
            &DualPaint::Solid(0x06040f, 1.0),
            1.0,
        );
    }
    let opts = NoiseLayersOpts {
        sources: vec![NoiseSource {
            kind: NoiseKind::Turbulence,
            base_frequency: [freq, freq],
            octaves: 4,
            seed: 29,
            stitch: false,
        }],
        layers: vec![NoiseLayer {
            source: 0,
            matrix,
            opacity: 0.9,
            blur,
        }],
        region: pigment_render::cmd::Region {
            x: 0.0,
            y: 0.0,
            w: W as f32,
            h: H as f32,
        },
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
    d.finish()
}

/// A blurred group of hard-edged bars, 1 to 12 px wide.
fn bars(bg: bool, cs: ColorSpace, blur: f32, min_w: f32, rgb: [u8; 3]) -> (Vec<u8>, String) {
    let mut b = SceneBuilder::new(W, H);
    let mut body = String::new();
    if bg {
        b.fill(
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
    b.group(gopts, None, |b| {
        let mut x = 30.0;
        for i in 0..12 {
            let w = min_w + i as f32;
            let c = rgb.map(|v| f32::from(v) / 255.0);
            b.fill(
                Shape::Rect {
                    x,
                    y: 40.0,
                    w,
                    h: 180.0,
                    rx: 0.0,
                },
                Paint::Solid([c[0], c[1], c[2], 1.0]),
                DrawOpts::default(),
            );
            x += w + 14.0;
        }
    });
    let mut x = 30.0;
    for i in 0..12 {
        let w = min_w + i as f32;
        let [r, g, b] = rgb;
        body +=
            &format!(r#"<rect x="{x}" y="40" width="{w}" height="180" fill="rgb({r},{g},{b})"/>"#);
        x += w + 14.0;
    }
    body += "</g>";
    (b.finish(), svg(W, H, &body))
}

struct Row {
    name: String,
    sigma: f32,
    gain: f32,
    cells: bool,
    auto: Fidelity,
    off: Fidelity,
    same: bool,
}

const SIGMAS: [f32; 10] = [2.0, 2.5, 3.0, 3.5, 4.0, 4.5, 5.0, 6.0, 8.0, 12.0];

fn sweep() -> Vec<Row> {
    let all = Region::all(W, H);
    let mut rows = Vec::new();
    let matrices = [
        (
            "tint e0459b -3.2/-1.1",
            tint_matrix(0xe0459b, -3.2, -1.1, 0),
        ),
        ("tint 30c0ff 2.4/0.6", tint_matrix(0x30c0ff, 2.4, 0.6, 1)),
        ("tint ffffff -8/-3.5", tint_matrix(0xffffff, -8.0, -3.5, 0)),
        ("tint ffffff 20/10", tint_matrix(0xffffff, 20.0, 10.0, 3)),
    ];
    for &sigma in &SIGMAS {
        for bg in [true, false] {
            for freq in [0.005f32, 0.01, 0.02, 0.04] {
                for (mn, m) in &matrices {
                    let s = noise(bg, freq, *m, sigma);
                    let want = resvg_render(&s.svg, W, H);
                    let gain = m[..20]
                        .as_chunks::<5>()
                        .0
                        .iter()
                        .flat_map(|r| r[..4].iter().map(|v| v.abs()))
                        .fold(0.0f32, f32::max);
                    let (a, o) = (fast(&s.cmds, Mode::Auto), fast(&s.cmds, Mode::Off));
                    rows.push(Row {
                        name: format!("noise bg {bg} f {freq} {mn}"),
                        sigma,
                        gain,
                        cells: in_prefix(&s.cmds),
                        auto: fidelity(&a, &want, W, all),
                        off: fidelity(&o, &want, W, all),
                        same: a == o,
                    });
                }
            }
            for (cs, min_w, rgb) in [
                (ColorSpace::Srgb, 1.0, [255, 255, 255]),
                (ColorSpace::Srgb, 6.0, [255, 230, 204]),
                (ColorSpace::Linear, 6.0, [255, 255, 255]),
            ] {
                let (cmds, body) = bars(bg, cs, sigma, min_w, rgb);
                let want = resvg_render(&body, W, H);
                let (a, o) = (fast(&cmds, Mode::Auto), fast(&cmds, Mode::Off));
                rows.push(Row {
                    name: format!("bars bg {bg} {cs:?} from {min_w} px"),
                    sigma,
                    gain: 0.0,
                    cells: in_prefix(&cmds),
                    auto: fidelity(&a, &want, W, all),
                    off: fidelity(&o, &want, W, all),
                    same: a == o,
                });
            }
        }
    }
    rows
}

#[test]
#[ignore]
fn coarse_rule_report() {
    for r in sweep() {
        let v = |f: &Fidelity| if meets_bar(f) { "meets " } else { "MISSES" };
        println!(
            "sigma {:>3} | {:<34} | cells {:<5} | auto {} {} | off {} {}",
            r.sigma,
            r.name,
            r.cells,
            v(&r.auto),
            r.auto,
            v(&r.off),
            r.off
        );
    }
}

/// Whether the rule puts a layer blurred by `sigma` with matrix gain `gain` on the cells (0 for a
/// group).
fn on_cells(sigma: f32, gain: f32) -> bool {
    let min = if gain <= coarse::STEEP_GAIN {
        coarse::MIN_SIGMA
    } else {
        coarse::MIN_SIGMA_STEEP
    };
    sigma >= min
}

#[test]
fn coarse_rule_holds_blurred_content_close_to_todays_path() {
    let rows = sweep();
    let mut admitted = 0;
    let mut bad = Vec::new();
    for r in &rows {
        let id = format!("sigma {} {}", r.sigma, r.name);
        if r.cells != on_cells(r.sigma, r.gain) {
            bad.push(format!(
                "{id}: on the cells {}, the rule says otherwise",
                r.cells
            ));
            continue;
        }
        if !r.cells {
            if !r.same {
                bad.push(format!("{id}: off the cells but not today's bytes"));
            }
            continue;
        }
        admitted += 1;
        let (a, o) = (&r.auto, &r.off);
        let close = a.max_err <= o.max_err + 4
            && a.psnr >= o.psnr - 1.5
            && a.within2 >= o.within2 - 0.02
            && a.within4 >= o.within4 - 0.01;
        // Where today's path passes with room to spare, the cells pass too.
        let roomy = meets_bar(o) && o.within2 >= 0.96 && o.within4 >= 0.997;
        if !close || (roomy && !meets_bar(a)) {
            bad.push(format!("{id}: cells {a} | today {o}"));
        }
    }
    assert!(
        admitted >= rows.len() / 3,
        "only {admitted} of {} on the cells",
        rows.len()
    );
    assert!(bad.is_empty(), "{} cases:\n{}", bad.len(), bad.join("\n"));
}

/// Whether every op (the blurred one is last) is in the cells' prefix.
fn in_prefix(cmds: &[u8]) -> bool {
    coarse::describe(cmds)
        .unwrap()
        .is_some_and(|p| p.prefix == p.ops)
}
