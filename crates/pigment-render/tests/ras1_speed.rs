//! Round 15 track S1's timing loop (ignored; run by hand): the nebula violet at 1920 x 1080 in
//! every quality, and a scene of paths, rects, rounded rects and strokes (the shapes the general
//! fill took over from tiny-skia), each drawn `RAS1_RUNS` times (default 21) after 3 warm-ups;
//! prints the minimum and median draw time. With `--features profile` it also prints each
//! stage's median. The same file runs on a baseline checkout for an A/B.
//!
//! `cargo test --release --test ras1_speed -- --ignored --nocapture`

use std::time::Instant;

use pigment_render::builder::SceneBuilder;
use pigment_render::cmd::{
    DrawOpts, FillRule, LineCap, LineJoin, Paint, Segment, Shape, Spread, Stop, StrokeStyle,
};
use pigment_render::rng::Rng;
use pigment_render::scenes::nebula_violet;
use pigment_render::{Quality, render};

/// 120 rounded rects, 60 rects, 80 random quad, cubic and line paths (half even-odd), 40 radial
/// rounded rects and 40 stroked paths, on 1920 x 1080 over an opaque background.
fn shapes() -> Vec<u8> {
    let (w, h) = (1920.0f32, 1080.0f32);
    let mut b = SceneBuilder::new(w as u32, h as u32);
    let mut rng = Rng::new(3.0);
    let mut r = |a: f32, z: f32| rng.range(f64::from(a), f64::from(z)) as f32;
    let solid = |c: [f32; 4]| Paint::Solid(c);
    let op = DrawOpts::default();
    b.fill(
        Shape::Rect {
            x: 0.0,
            y: 0.0,
            w,
            h,
            rx: 0.0,
        },
        solid([0.05, 0.05, 0.1, 1.0]),
        op,
    );
    for i in 0..180 {
        let (x, y) = (r(0.0, w - 300.0), r(0.0, h - 300.0));
        let (rw, rh) = (r(4.0, 300.0), r(4.0, 300.0));
        b.fill(
            Shape::Rect {
                x,
                y,
                w: rw,
                h: rh,
                rx: if i < 120 { r(1.0, 40.0) } else { 0.0 },
            },
            solid([r(0.0, 1.0), r(0.0, 1.0), r(0.0, 1.0), r(0.2, 1.0)]),
            op,
        );
    }
    for i in 0..120 {
        let (cx, cy, s) = (r(200.0, w - 200.0), r(200.0, h - 200.0), r(10.0, 180.0));
        let mut p = || (cx + r(-s, s), cy + r(-s, s));
        let (x, y) = p();
        let mut segments = vec![Segment::MoveTo(x, y)];
        for k in 0..8 {
            let (x, y) = p();
            segments.push(match k % 3 {
                0 => Segment::LineTo(x, y),
                1 => {
                    let (x1, y1) = p();
                    Segment::QuadTo(x1, y1, x, y)
                }
                _ => {
                    let ((x1, y1), (x2, y2)) = (p(), p());
                    Segment::CubicTo(x1, y1, x2, y2, x, y)
                }
            });
        }
        segments.push(Segment::Close);
        let fill_rule = if i % 2 == 0 {
            FillRule::EvenOdd
        } else {
            FillRule::NonZero
        };
        let shape = Shape::Path {
            segments,
            fill_rule,
        };
        let paint = solid([r(0.0, 1.0), r(0.0, 1.0), r(0.0, 1.0), r(0.2, 1.0)]);
        if i < 80 {
            b.fill(shape, paint, op);
        } else {
            let style = StrokeStyle {
                width: r(1.5, 8.0),
                dash: Vec::new(),
                dash_offset: 0.0,
                cap: LineCap::Round,
                join: LineJoin::Round,
            };
            b.stroke(shape, paint, style, op);
        }
    }
    for _ in 0..40 {
        let (x, y, s) = (r(0.0, w - 250.0), r(0.0, h - 250.0), r(20.0, 250.0));
        let stop = |o: f32, a: f32| Stop {
            offset: o,
            color: [0.9, 0.6, 0.3, a],
        };
        b.fill(
            Shape::Rect {
                x,
                y,
                w: s,
                h: s,
                rx: s / 5.0,
            },
            Paint::Radial {
                cx: x + s / 2.0,
                cy: y + s / 2.0,
                r: s / 2.0,
                fx: x + s / 2.0,
                fy: y + s / 2.0,
                spread: Spread::Pad,
                transform: None,
                stops: vec![stop(0.0, 0.9), stop(1.0, 0.0)],
            },
            op,
        );
    }
    b.finish()
}

/// 24 large radial ellipses (300 to 1,000 pixels across; 2, 3 and 5 stops, translucent) on
/// 1920 x 1080: the gradient spans past the old 256-pixel limit.
fn glows() -> Vec<u8> {
    let mut b = SceneBuilder::new(1920, 1080);
    let mut rng = Rng::new(5.0);
    let mut r = |a: f32, z: f32| rng.range(f64::from(a), f64::from(z)) as f32;
    for i in 0..24 {
        let rad = r(150.0, 500.0);
        let (cx, cy) = (
            r(rad, 1920.0 - rad),
            r(rad.min(540.0), (1080.0 - rad).max(540.0)),
        );
        let n = [2, 3, 5][i % 3];
        let stops = (0..n)
            .map(|k| Stop {
                offset: k as f32 / (n - 1) as f32,
                color: [0.9, 0.5 + 0.1 * k as f32, 0.3, 0.8 - 0.15 * k as f32],
            })
            .collect();
        b.fill(
            Shape::Ellipse {
                cx,
                cy,
                rx: rad,
                ry: rad * 0.8,
            },
            Paint::Radial {
                cx,
                cy,
                r: rad,
                fx: cx,
                fy: cy,
                spread: Spread::Pad,
                transform: None,
                stops,
            },
            DrawOpts::default(),
        );
    }
    b.finish()
}

fn time(name: &str, cmds: &[u8], q: Quality) {
    let runs: usize = std::env::var("RAS1_RUNS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(21);
    for _ in 0..3 {
        render(cmds, q, &[]).unwrap();
    }
    #[cfg(feature = "profile")]
    pigment_render::profile::take();
    let mut t = Vec::new();
    #[cfg(feature = "profile")]
    let mut stages: Vec<Vec<f64>> = vec![Vec::new(); pigment_render::profile::COUNT];
    for _ in 0..runs {
        let s = Instant::now();
        render(cmds, q, &[]).unwrap();
        t.push(s.elapsed().as_secs_f64() * 1000.0);
        #[cfg(feature = "profile")]
        for (v, ms) in stages.iter_mut().zip(pigment_render::profile::take()) {
            v.push(ms);
        }
    }
    let med = |v: &mut Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    let min = t.iter().copied().fold(f64::INFINITY, f64::min);
    println!(
        "{name:<8} {q:?}: min {min:8.2} ms, median {:8.2} ms",
        med(&mut t)
    );
    #[cfg(feature = "profile")]
    {
        let line: Vec<String> = stages
            .iter_mut()
            .enumerate()
            .filter_map(|(i, v)| {
                let m = med(v);
                (m >= 0.05).then(|| format!("{} {m:.2}", pigment_render::profile::NAMES[i]))
            })
            .collect();
        println!("         stages: {}", line.join(", "));
    }
}

#[test]
#[ignore]
fn speed() {
    let nebula = nebula_violet(1920, 1080).cmds;
    let shapes = shapes();
    let glows = glows();
    let only = std::env::var("RAS1_QUALITY").ok();
    for q in [Quality::Turbo, Quality::Fast, Quality::Exact] {
        if only
            .as_deref()
            .is_some_and(|o| !format!("{q:?}").eq_ignore_ascii_case(o))
        {
            continue;
        }
        time("nebula", &nebula, q);
        time("shapes", &shapes, q);
        time("glows", &glows, q);
    }
}
