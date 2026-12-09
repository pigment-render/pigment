//! Round 16 track S4's timing loop (ignored; run by hand): the bench's plain gradient (a
//! covering rect with a three-stop linear gradient on its box) and a scene of gradient-filled
//! shapes inside the canvas (linear in every spread, radials with a focus, on rects, rounded
//! rects, ellipses and paths), and a covering radial with its focus off the centre (highp), at 1920 x 1080 in Fast, each drawn `RAS4_RUNS` times (default 21)
//! after 3 warm-ups; prints the minimum and median draw time. The same file runs on a baseline
//! checkout for an A/B.
//!
//! `cargo test --release --test ras4_speed -- --ignored --nocapture`

use std::time::Instant;

use pigment_render::builder::SceneBuilder;
use pigment_render::cmd::{DrawOpts, Paint, Segment, Shape, Spread, Stop};
use pigment_render::rng::Rng;
use pigment_render::{Quality, render};

const W: f32 = 1920.0;
const H: f32 = 1080.0;

fn hex(c: u32) -> [f32; 4] {
    let ch = |s: u32| ((c >> s) & 255) as f32 / 255.0;
    [ch(16), ch(8), ch(0), 1.0]
}

/// `bench/scenes/gradient.ts`: the rect over the canvas, its gradient on the rect's box.
fn gradient() -> Vec<u8> {
    let mut b = SceneBuilder::new(W as u32, H as u32);
    let stops = [(0.0, 0x1b1464), (0.55, 0xc2306b), (1.0, 0xf7b267)]
        .map(|(offset, c)| Stop {
            offset,
            color: hex(c),
        })
        .to_vec();
    b.fill(
        Shape::Rect {
            x: 0.0,
            y: 0.0,
            w: W,
            h: H,
            rx: 0.0,
        },
        Paint::Linear {
            x1: 0.0,
            y1: 0.0,
            x2: 1.0,
            y2: 1.0,
            spread: Spread::Pad,
            transform: Some([W, 0.0, 0.0, H, 0.0, 0.0]),
            stops,
        },
        DrawOpts::default(),
    );
    b.finish()
}

/// The rect over the canvas with a radial gradient whose focus is off its centre (the highp
/// pipeline), four translucent stops, reflected.
fn focal() -> Vec<u8> {
    let mut b = SceneBuilder::new(W as u32, H as u32);
    let stops = [
        (0.0, 0x1b1464),
        (0.3, 0xc2306b),
        (0.7, 0xf7b267),
        (1.0, 0x204060),
    ]
    .map(|(offset, c)| Stop {
        offset,
        color: {
            let mut v = hex(c);
            v[3] = 0.8;
            v
        },
    })
    .to_vec();
    b.fill(
        Shape::Rect {
            x: 0.0,
            y: 0.0,
            w: W,
            h: H,
            rx: 0.0,
        },
        Paint::Radial {
            cx: 0.5,
            cy: 0.5,
            r: 0.4,
            fx: 0.35,
            fy: 0.4,
            spread: Spread::Reflect,
            transform: Some([W, 0.0, 0.0, H, 0.0, 0.0]),
            stops,
        },
        DrawOpts::default(),
    );
    b.finish()
}

/// 240 shapes inside the canvas over an opaque background: rects, rounded rects, ellipses and
/// paths, each with a linear gradient (pad, reflect or repeat) or a radial one with its focus
/// off the centre, 2 to 5 stops, opaque or translucent, on the shape's box.
fn shapes() -> Vec<u8> {
    let mut b = SceneBuilder::new(W as u32, H as u32);
    let mut rng = Rng::new(5.0);
    let mut r = |a: f32, z: f32| rng.range(f64::from(a), f64::from(z)) as f32;
    let op = DrawOpts::default();
    b.fill(
        Shape::Rect {
            x: 0.0,
            y: 0.0,
            w: W,
            h: H,
            rx: 0.0,
        },
        Paint::Solid([0.05, 0.05, 0.1, 1.0]),
        op,
    );
    for i in 0..240 {
        let (x, y) = (r(10.0, W - 420.0), r(10.0, H - 420.0));
        let (sw, sh) = (r(20.0, 400.0), r(20.0, 400.0));
        let shape = match i % 4 {
            0 => Shape::Rect {
                x,
                y,
                w: sw,
                h: sh,
                rx: 0.0,
            },
            1 => Shape::Rect {
                x,
                y,
                w: sw,
                h: sh,
                rx: r(2.0, 30.0),
            },
            2 => Shape::Ellipse {
                cx: x + sw / 2.0,
                cy: y + sh / 2.0,
                rx: sw / 2.0,
                ry: sh / 2.0,
            },
            _ => {
                let mut segments = vec![Segment::MoveTo(x, y)];
                for k in 0..6 {
                    let (px, py) = (x + r(0.0, sw), y + r(0.0, sh));
                    segments.push(if k % 2 == 0 {
                        Segment::LineTo(px, py)
                    } else {
                        Segment::QuadTo(x + r(0.0, sw), y + r(0.0, sh), px, py)
                    });
                }
                segments.push(Segment::Close);
                Shape::Path {
                    segments,
                    fill_rule: pigment_render::cmd::FillRule::NonZero,
                }
            }
        };
        let n = 2 + i % 4;
        let opaque = i % 3 == 0;
        let stops = (0..n)
            .map(|k| Stop {
                offset: k as f32 / (n - 1) as f32,
                color: [
                    r(0.0, 1.0),
                    r(0.0, 1.0),
                    r(0.0, 1.0),
                    if opaque { 1.0 } else { r(0.3, 1.0) },
                ],
            })
            .collect();
        let spread = match i % 3 {
            0 => Spread::Pad,
            1 => Spread::Reflect,
            _ => Spread::Repeat,
        };
        let transform = Some([sw, 0.0, 0.0, sh, x, y]);
        let paint = if i % 5 < 3 {
            Paint::Linear {
                x1: r(0.0, 0.5),
                y1: r(0.0, 0.5),
                x2: r(0.5, 1.0),
                y2: r(0.5, 1.0),
                spread,
                transform,
                stops,
            }
        } else {
            Paint::Radial {
                cx: 0.5,
                cy: 0.5,
                r: r(0.3, 0.6),
                fx: r(0.3, 0.7),
                fy: r(0.3, 0.7),
                spread,
                transform,
                stops,
            }
        };
        b.fill(shape, paint, op);
    }
    b.finish()
}

fn time(name: &str, cmds: &[u8]) {
    let runs: usize = std::env::var("RAS4_RUNS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(21);
    for _ in 0..3 {
        render(cmds, Quality::Fast, &[]).unwrap();
    }
    let mut t: Vec<f64> = (0..runs)
        .map(|_| {
            let s = Instant::now();
            render(cmds, Quality::Fast, &[]).unwrap();
            s.elapsed().as_secs_f64() * 1e3
        })
        .collect();
    t.sort_by(f64::total_cmp);
    println!(
        "{name:10} min {:7.2} ms  median {:7.2} ms",
        t[0],
        t[runs / 2]
    );
}

#[test]
#[ignore]
fn ras4_speed() {
    time("gradient", &gradient());
    time("shapes", &shapes());
    time("focal", &focal());
}
