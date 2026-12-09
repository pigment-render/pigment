//! Track R: no decodable command buffer panics (or, in WASM, traps) a render.
//!
//! A seeded generator writes random scenes with [`SceneBuilder`]: every op, nested groups with
//! masks, regions, blur and colour matrices, noise layers, grain and externals, with numbers
//! drawn from ordinary ranges and from a pool of extremes (signed zeros, subnormals, values near
//! 2^24, 5.4e8, 1e9, 2e9 and f32::MAX, tiny and huge transforms, huge blurs and frequencies).
//! Each scene is rendered in Fast, Turbo and Exact, and also with random bytes of its buffer
//! changed (whatever still decodes is rendered). Every render must return, `Ok` or `Err`,
//! without panicking. Deterministic: fixed seeds, a fixed case count, small canvases.
//!
//! Ignored helpers: `no_buffer_panics_long` (`R_FUZZ_CASES` scenes per range), `one_case`
//! (`R_FUZZ_SEED`, `R_FUZZ_WILD`, `R_FUZZ_MUT`: one scene, printed and rendered uncaught) and
//! `result_hashes`. `R_FUZZ_TRACE` prints each seed, each caught panic and each render slower
//! than 300 ms.

use std::panic::{AssertUnwindSafe, catch_unwind};

use pigment_render::builder::SceneBuilder;
use pigment_render::cmd::{
    ColorSpace, DrawOpts, FillRule, GrainOpts, GroupOpts, LineCap, LineJoin, NoiseKind, NoiseLayer,
    NoiseLayersOpts, NoiseSource, Op, Paint, Region, Segment, Shape, Spread, Stop, StrokeStyle,
    decode,
};
use pigment_render::rng::Rng;
use pigment_render::{External, Quality, render};

/// Numbers that have broken renderers: zeros, subnormals, the f32 integer limit, tiny-skia's
/// fixed-point limits and its covering-rect limit, and the ends of f32.
const EXTREMES: [f32; 30] = [
    0.0,
    -0.0,
    1e-45,
    -1e-45,
    1.1754944e-38,
    1e-20,
    1e-7,
    0.5,
    -0.5,
    1e4,
    -3.2767e4,
    3.2768e4,
    6.5536e4,
    1e6,
    1.6777216e7,
    -1.6777217e7,
    1e8,
    5.4e8,
    -5.4e8,
    1e9,
    -1e9,
    2e9,
    -2e9,
    2.1474836e9,
    4.2949673e9,
    1e12,
    1e20,
    -1e30,
    3.4e38,
    f32::MIN,
];

struct Gen {
    rng: Rng,
    /// Chance of an extreme instead of an ordinary number.
    wild: f64,
    /// Whether externals may be written (not in a mask spliced in with `raw_ops`).
    externals: bool,
}

impl Gen {
    fn chance(&mut self, p: f64) -> bool {
        self.rng.next() < p
    }

    fn int(&mut self, n: usize) -> usize {
        ((self.rng.next() * n as f64) as usize).min(n - 1)
    }

    fn num(&mut self, lo: f64, hi: f64) -> f32 {
        if self.chance(self.wild) {
            self.rng.pick(&EXTREMES)
        } else {
            self.rng.range(lo, hi) as f32
        }
    }

    fn coord(&mut self) -> f32 {
        self.num(-20.0, 80.0)
    }

    fn len(&mut self) -> f32 {
        self.num(-2.0, 60.0)
    }

    fn unit(&mut self) -> f32 {
        self.num(-0.1, 1.1)
    }

    fn color(&mut self) -> [f32; 4] {
        [self.unit(), self.unit(), self.unit(), self.unit()]
    }

    fn matrix(&mut self) -> [f32; 6] {
        match self.int(6) {
            0 => [1.0, 0.0, 0.0, 1.0, self.coord(), self.coord()],
            1 => {
                let s = self.num(0.1, 3.0);
                [s, 0.0, 0.0, self.num(0.1, 3.0), self.coord(), self.coord()]
            }
            2 => {
                let a = self.rng.range(0.0, 6.3) as f32;
                let s = self.num(0.2, 2.0);
                let (sn, cs) = a.sin_cos();
                [s * cs, s * sn, -s * sn, s * cs, self.coord(), self.coord()]
            }
            3 => {
                let s = self
                    .rng
                    .pick(&[1e-30f32, 1e-20, 1e-8, 1e8, 1e15, 1e20, 1e30]);
                [s, 0.0, 0.0, s, self.coord(), self.coord()]
            }
            4 => [
                -1.0,
                0.0,
                0.0,
                self.num(0.5, 2.0),
                self.coord(),
                self.coord(),
            ],
            _ => [0; 6].map(|_| self.num(-3.0, 3.0)),
        }
    }

    fn opt_matrix(&mut self, p: f64) -> Option<[f32; 6]> {
        self.chance(p).then(|| self.matrix())
    }

    fn shape(&mut self) -> Shape {
        match self.int(3) {
            0 => Shape::Rect {
                x: self.coord(),
                y: self.coord(),
                w: self.len(),
                h: self.len(),
                rx: if self.chance(0.5) { 0.0 } else { self.len() },
            },
            1 => Shape::Ellipse {
                cx: self.coord(),
                cy: self.coord(),
                rx: self.len(),
                ry: self.len(),
            },
            _ => {
                let n = self.int(12);
                let segments = (0..n)
                    .map(|_| match self.int(5) {
                        0 => Segment::MoveTo(self.coord(), self.coord()),
                        1 => Segment::LineTo(self.coord(), self.coord()),
                        2 => {
                            Segment::QuadTo(self.coord(), self.coord(), self.coord(), self.coord())
                        }
                        3 => Segment::CubicTo(
                            self.coord(),
                            self.coord(),
                            self.coord(),
                            self.coord(),
                            self.coord(),
                            self.coord(),
                        ),
                        _ => Segment::Close,
                    })
                    .collect();
                Shape::Path {
                    fill_rule: if self.chance(0.5) {
                        FillRule::EvenOdd
                    } else {
                        FillRule::NonZero
                    },
                    segments,
                }
            }
        }
    }

    fn spread(&mut self) -> Spread {
        [Spread::Pad, Spread::Reflect, Spread::Repeat][self.int(3)]
    }

    fn stops(&mut self) -> Vec<Stop> {
        let n = self.int(6);
        (0..n)
            .map(|_| Stop {
                offset: self.unit(),
                color: self.color(),
            })
            .collect()
    }

    fn paint(&mut self) -> Paint {
        match self.int(4) {
            0 | 1 => Paint::Solid(self.color()),
            2 => Paint::Linear {
                x1: self.coord(),
                y1: self.coord(),
                x2: self.coord(),
                y2: self.coord(),
                spread: self.spread(),
                transform: self.opt_matrix(0.3),
                stops: self.stops(),
            },
            _ => {
                let (cx, cy) = (self.coord(), self.coord());
                let on = self.chance(0.6);
                Paint::Radial {
                    cx,
                    cy,
                    r: self.len(),
                    fx: if on { cx } else { self.coord() },
                    fy: if on { cy } else { self.coord() },
                    spread: self.spread(),
                    transform: self.opt_matrix(0.5),
                    stops: self.stops(),
                }
            }
        }
    }

    fn draw_opts(&mut self) -> DrawOpts {
        DrawOpts {
            opacity: self.unit(),
            transform: self.opt_matrix(0.4),
        }
    }

    fn stroke_style(&mut self) -> StrokeStyle {
        let n = if self.chance(0.6) { 0 } else { self.int(5) };
        StrokeStyle {
            width: self.num(-1.0, 8.0),
            dash: (0..n).map(|_| self.num(-1.0, 10.0)).collect(),
            dash_offset: self.num(-5.0, 5.0),
            cap: [LineCap::Butt, LineCap::Round, LineCap::Square][self.int(3)],
            join: [LineJoin::Miter, LineJoin::Round, LineJoin::Bevel][self.int(3)],
        }
    }

    fn blur(&mut self) -> f32 {
        if self.chance(0.5) {
            0.0
        } else if self.chance(self.wild) {
            self.rng.pick(&[
                1e-30f32, 1e-3, 0.1, 1.9, 2.0, 2.1, 1e3, 1e5, 1e7, 1e9, 3.4e38, -1.0,
            ])
        } else {
            self.rng.range(0.0, 12.0) as f32
        }
    }

    fn region(&mut self) -> Region {
        Region {
            x: self.coord(),
            y: self.coord(),
            w: self.len(),
            h: self.len(),
        }
    }

    fn color_matrix(&mut self) -> [f32; 20] {
        [0; 20].map(|_| self.num(-1.0, 2.0))
    }

    fn color_space(&mut self) -> ColorSpace {
        if self.chance(0.5) {
            ColorSpace::Linear
        } else {
            ColorSpace::Srgb
        }
    }

    fn noise_source(&mut self) -> NoiseSource {
        let f = |g: &mut Self| {
            if g.chance(g.wild) {
                g.rng
                    .pick(&[0.0f32, -0.0, 1e-30, 1e-6, 1e3, 1e6, 1e9, 3.4e38, -0.5])
            } else {
                g.rng.range(0.0, 0.2) as f32
            }
        };
        NoiseSource {
            kind: if self.chance(0.5) {
                NoiseKind::FractalNoise
            } else {
                NoiseKind::Turbulence
            },
            base_frequency: [f(self), f(self)],
            octaves: if self.chance(self.wild) {
                self.rng.pick(&[0u32, 9, 24, 40])
            } else {
                self.int(5) as u32
            },
            seed: if self.chance(self.wild) {
                self.rng.pick(&[i32::MIN, i32::MAX, -1, 0])
            } else {
                self.int(1000) as i32
            },
            stitch: self.chance(0.4),
        }
    }

    /// Ops into `b`, `depth` levels of nesting left. `ext` collects the externals' bounds.
    fn ops(&mut self, b: &mut SceneBuilder, depth: u32, ext: &mut Vec<(u32, u32, u32, u32)>) {
        let n = 1 + self.int(4);
        for _ in 0..n {
            self.op(b, depth, ext);
        }
    }

    fn op(&mut self, b: &mut SceneBuilder, depth: u32, ext: &mut Vec<(u32, u32, u32, u32)>) {
        let kinds = match (depth, self.externals) {
            (0, _) => 3,
            (_, false) => 6,
            _ => 7,
        };
        match self.int(kinds) {
            0 => {
                let (s, p, o) = (self.shape(), self.paint(), self.draw_opts());
                b.fill(s, p, o);
            }
            1 => {
                let (s, p, st, o) = (
                    self.shape(),
                    self.paint(),
                    self.stroke_style(),
                    self.draw_opts(),
                );
                b.stroke(s, p, st, o);
            }
            2 => {
                // A background and a sky: the pair `draw::fill_pair` and the sky path draw.
                let (w, h) = (b.width() as f32, b.height() as f32);
                let m = self.num(0.0, 30.0).abs().min(1e37);
                let rect = Shape::Rect {
                    x: -m,
                    y: -m,
                    w: w + 2.0 * m,
                    h: h + 2.0 * m,
                    rx: 0.0,
                };
                if self.chance(0.6) {
                    b.fill(
                        rect.clone(),
                        Paint::Solid([0.1, 0.2, 0.3, 1.0]),
                        DrawOpts::default(),
                    );
                }
                let stops = vec![
                    Stop {
                        offset: 0.0,
                        color: self.color(),
                    },
                    Stop {
                        offset: 1.0,
                        color: self.color(),
                    },
                ];
                b.fill(
                    rect,
                    Paint::Radial {
                        cx: 0.5,
                        cy: 0.4,
                        r: self.num(0.2, 1.0),
                        fx: 0.5,
                        fy: 0.4,
                        spread: Spread::Pad,
                        transform: Some([w, 0.0, 0.0, h, 0.0, 0.0]),
                        stops,
                    },
                    self.draw_opts(),
                );
            }
            3 => {
                let opts = GroupOpts {
                    opacity: self.unit(),
                    region: self.chance(0.3).then(|| self.region()),
                    transform: self.opt_matrix(0.3),
                    blur: self.blur(),
                    color_matrix: self.chance(0.3).then(|| self.color_matrix()),
                    color_space: self.color_space(),
                };
                // A transform with an effect is `Error::Invalid`; keep most groups valid.
                let opts = if opts.transform.is_some() && self.chance(0.9) {
                    GroupOpts {
                        blur: 0.0,
                        color_matrix: None,
                        ..opts
                    }
                } else {
                    opts
                };
                let seed = self.rng.next() * 1e9;
                let masked = self.chance(0.3);
                let mut mask_ops = SceneBuilder::new(b.width(), b.height());
                if masked {
                    let mut g = Gen {
                        rng: Rng::new(seed),
                        wild: self.wild,
                        externals: false,
                    };
                    g.ops(&mut mask_ops, depth - 1, &mut Vec::new());
                }
                let mask_bytes = mask_ops.finish();
                let mask = |mb: &mut SceneBuilder| mb.raw_ops(&mask_bytes);
                let mask: Option<&dyn Fn(&mut SceneBuilder)> =
                    if masked { Some(&mask) } else { None };
                b.group(opts, mask, |b| self.ops(b, depth - 1, ext));
            }
            4 => {
                let sources: Vec<_> = (0..1 + self.int(2)).map(|_| self.noise_source()).collect();
                let layers = (0..1 + self.int(3))
                    .map(|_| NoiseLayer {
                        source: self.int(sources.len()) as u32,
                        matrix: self.color_matrix(),
                        opacity: self.unit(),
                        blur: self.blur(),
                    })
                    .collect();
                let opts = NoiseLayersOpts {
                    sources,
                    layers,
                    region: self.region(),
                    color_space: self.color_space(),
                    opacity: self.unit(),
                };
                b.noise_layers(opts, |b| self.ops(b, depth - 1, ext));
            }
            5 => {
                let opts = GrainOpts {
                    source: self.noise_source(),
                    matrix: self.color_matrix(),
                    tile_w: self.num(1.0, 64.0),
                    tile_h: self.num(1.0, 64.0),
                    color_space: self.color_space(),
                    opacity: self.unit(),
                };
                b.grain(opts);
            }
            _ => {
                let (w, h) = (b.width(), b.height());
                let x = self.int(w as usize) as u32;
                let y = self.int(h as usize) as u32;
                let bw = self.int((w - x) as usize + 1) as u32;
                let bh = self.int((h - y) as usize + 1) as u32;
                b.external(Region {
                    x: x as f32,
                    y: y as f32,
                    w: bw as f32,
                    h: bh as f32,
                });
                ext.push((x, y, bw, bh));
            }
        }
    }
}

/// Each external's bounds and pixels.
type Externals = Vec<((u32, u32, u32, u32), Vec<u8>)>;

/// A random scene: its buffer and its externals' pixels.
fn scene(seed: f64, wild: f64) -> (Vec<u8>, Externals) {
    scene_sized(seed, wild, None)
}

/// [`scene`] on a canvas of `size` when given (the rest of the scene is the same).
fn scene_sized(seed: f64, wild: f64, size: Option<(u32, u32)>) -> (Vec<u8>, Externals) {
    let mut g = Gen {
        rng: Rng::new(seed),
        wild,
        externals: true,
    };
    let (w, h) = (1 + g.int(48) as u32, 1 + g.int(40) as u32);
    let (w, h) = size.unwrap_or((w, h));
    let (vx, vy) = if g.chance(0.2) {
        (g.coord(), g.coord())
    } else {
        (0.0, 0.0)
    };
    let mut b = SceneBuilder::with_view(w, h, vx, vy);
    let mut ext = Vec::new();
    g.ops(&mut b, 3, &mut ext);
    let pixels = ext
        .into_iter()
        .map(|e| {
            let n = (e.2 * e.3 * 4) as usize;
            let px = (0..n).map(|i| (i * 37 % 251) as u8).collect();
            (e, px)
        })
        .collect();
    (b.finish(), pixels)
}

/// Renders made and how many returned `Ok`.
#[derive(Default)]
struct Tally {
    renders: u32,
    ok: u32,
}

/// Render `cmds` in every quality; the panic message of the first that panics.
fn try_render(cmds: &[u8], ext: &Externals, tally: &mut Tally) -> Option<String> {
    let externals: Vec<External> = ext
        .iter()
        .map(|(b, px)| External {
            rgba: px,
            bounds: *b,
        })
        .collect();
    for q in [Quality::Fast, Quality::Turbo, Quality::Exact] {
        let t = std::time::Instant::now();
        let r = catch_unwind(AssertUnwindSafe(|| render(cmds, q, &externals)));
        if std::env::var_os("R_FUZZ_TRACE").is_some() && t.elapsed().as_millis() > 300 {
            eprintln!("slow {q:?}: {:?}", t.elapsed());
        }
        tally.renders += 1;
        tally.ok += u32::from(matches!(r, Ok(Ok(_))));
        if let Err(e) = r {
            let msg = e
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            if tiny_skia_hairline_assert(&msg) {
                continue;
            }
            return Some(format!("{q:?}: {msg}"));
        }
    }
    None
}

/// A documented tiny-skia debug-only exception: its hairline scanner (`scan/hairline.rs`,
/// `compute_nocheck_*_bounds`) has `debug_assert!(points[i].is_finite())`, and a scene with a
/// non-finite hairline point (seeds 1155 at wild 0.25 and 101020 at wild 0.6) trips it in a debug
/// build. Release compiles the assert out and draws what it draws, so those are the shipped bytes
/// (the `result_hashes` corpus pins them). Not ours to patch; S5 replaces the hairline scanner.
/// Only the debug build can see it, and only that exact message is let through.
fn tiny_skia_hairline_assert(msg: &str) -> bool {
    cfg!(debug_assertions)
        && msg.starts_with("assertion failed: points[")
        && msg.ends_with("].is_finite()")
}

/// Four copies of `cmds` with one to three bytes after the header changed.
fn mutations(seed: f64, cmds: &[u8]) -> Vec<Vec<u8>> {
    let mut rng = Rng::new(seed * 7.0 + 3.0);
    (0..4)
        .map(|_| {
            let mut c = cmds.to_vec();
            for _ in 0..1 + (rng.next() * 3.0) as usize {
                let at = 20 + (rng.next() * (c.len() - 20) as f64) as usize;
                if at < c.len() {
                    c[at] = (rng.next() * 256.0) as u8;
                }
            }
            c
        })
        .collect()
}

fn run(cases: u32, base_seed: f64, wild: f64, mutate: bool, tally: &mut Tally) -> Vec<String> {
    run_sized(cases, base_seed, wild, mutate, None, tally)
}

fn run_sized(
    cases: u32,
    base_seed: f64,
    wild: f64,
    mutate: bool,
    size: Option<(u32, u32)>,
    tally: &mut Tally,
) -> Vec<String> {
    let mut found = Vec::new();
    for i in 0..cases {
        let seed = base_seed + f64::from(i);
        let (cmds, ext) = scene_sized(seed, wild, size);
        if std::env::var_os("R_FUZZ_TRACE").is_some() {
            eprintln!("seed {seed}");
        }
        if let Err(e) = decode(&cmds) {
            panic!("seed {seed}: the generator wrote a bad buffer: {e}");
        }
        if let Some(m) = try_render(&cmds, &ext, tally) {
            found.push(format!("seed {seed}: {m}"));
        }
        if mutate {
            for (k, c) in mutations(seed, &cmds).iter().enumerate() {
                if std::env::var_os("R_FUZZ_TRACE").is_some() {
                    eprintln!("seed {seed} mutation {k}");
                }
                if decode(c).is_ok()
                    && let Some(m) = try_render(c, &ext, tally)
                {
                    found.push(format!("seed {seed} mutation {k}: {m}"));
                }
            }
        }
    }
    found
}

/// Panics caught from renders are reported by `run`; the hook prints them only when tracing.
fn quiet_panics() {
    std::panic::set_hook(Box::new(|info| {
        if std::env::var_os("R_FUZZ_TRACE").is_some() {
            eprintln!("panic: {info}");
        }
    }));
}

/// The bounded run the suite keeps, each scene in three qualities: 200 scenes with four changed
/// copies each, 200 wilder ones, and 60 on fixed canvases (300 x 40 with changed copies, and
/// 8192 x 3, which tiny-skia draws in tiles). At least 90% of the renders must return `Ok`.
#[test]
fn no_buffer_panics() {
    quiet_panics();
    // About 17 s in release. Seeds 1 to 999 hold strokes under scales of 1e15 and more, which
    // tiny-skia's stroker takes seconds over (resvg too); the long run covers them.
    let mut tally = Tally::default();
    let mut found = run(200, 1000.0, 0.25, true, &mut tally);
    found.extend(run(200, 101_000.0, 0.6, false, &mut tally));
    // Fixed canvas sizes: wider than the 127 columns a saturated box can end at, and wider than
    // tiny-skia's 8191-pixel tiles.
    let mut sized = Tally::default();
    found.extend(run_sized(
        40,
        201_000.0,
        0.4,
        true,
        Some((300, 40)),
        &mut sized,
    ));
    found.extend(run_sized(
        20,
        202_000.0,
        0.4,
        false,
        Some((8192, 3)),
        &mut sized,
    ));
    let _ = std::panic::take_hook();
    // Most renders must draw, so the generator keeps reaching the drawing code rather than the
    // decoder's or the renderer's errors: at 63e29bc, 2,811 of 2,931 (96%) and 513 of 531 (97%).
    for (name, t) in [("random sizes", &tally), ("fixed sizes", &sized)] {
        assert!(
            t.ok * 10 >= t.renders * 9,
            "{name}: only {} of {} renders returned Ok",
            t.ok,
            t.renders
        );
    }
    assert!(
        found.is_empty(),
        "{} panics:\n{}",
        found.len(),
        found.join("\n")
    );
}

/// A longer sweep for exploring (not part of the suite's time budget).
#[test]
#[ignore]
fn no_buffer_panics_long() {
    let cases: u32 = std::env::var("R_FUZZ_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5000);
    quiet_panics();
    let mut tally = Tally::default();
    let mut found = run(cases, 1_000_000.0, 0.3, true, &mut tally);
    found.extend(run(cases, 2_000_000.0, 0.7, false, &mut tally));
    let _ = std::panic::take_hook();
    assert!(
        found.is_empty(),
        "{} panics:\n{}",
        found.len(),
        found.join("\n")
    );
}

/// One case, by seed (`R_FUZZ_SEED`, `R_FUZZ_WILD`), printed and rendered without catching.
#[test]
#[ignore]
fn one_case() {
    let seed: f64 = std::env::var("R_FUZZ_SEED").unwrap().parse().unwrap();
    let wild: f64 = std::env::var("R_FUZZ_WILD")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.25);
    let (cmds, ext) = scene(seed, wild);
    let cmds = match std::env::var("R_FUZZ_MUT")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
    {
        Some(k) => mutations(seed, &cmds).swap_remove(k),
        None => cmds,
    };
    eprintln!("{:#?}", decode(&cmds).unwrap());
    let externals: Vec<External> = ext
        .iter()
        .map(|(b, px)| External {
            rgba: px,
            bounds: *b,
        })
        .collect();
    for q in [Quality::Fast, Quality::Turbo, Quality::Exact] {
        eprintln!("{q:?}");
        let _ = render(&cmds, q, &externals);
    }
}

/// Whether `ops` hold a noise source with more than 255 octaves.
fn huge_octaves(ops: &[Op]) -> bool {
    ops.iter().any(|op| match op {
        Op::Group { mask, children, .. } => {
            mask.as_deref().is_some_and(huge_octaves) || huge_octaves(children)
        }
        Op::NoiseLayers { opts, shape } => {
            opts.sources.iter().any(|s| s.octaves > 255) || huge_octaves(shape)
        }
        Op::Grain(g) => g.source.octaves > 255,
        _ => false,
    })
}

/// For the byte-identity check against another build: 11,000 buffers (3,000 scenes from three
/// seed ranges, two of them with four changed copies each), from case `R_FUZZ_START` on, each
/// rendered in every quality and printed as a hash of its result (or its error; buffers asking
/// for more than 255 octaves are skipped). A render that
/// panics prints `panic`; one that aborts the process ends the output, and the driver resumes
/// after it.
#[test]
#[ignore]
fn result_hashes() {
    let start: usize = std::env::var("R_FUZZ_START")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut cases = Vec::new();
    for (base, wild, mutate) in [
        (1.0, 0.25, true),
        (100_000.0, 0.6, false),
        (3_000_000.0, 0.4, true),
    ] {
        for i in 0..1000u32 {
            let seed = base + f64::from(i);
            let (cmds, ext) = scene(seed, wild);
            if mutate {
                cases.extend(mutations(seed, &cmds).into_iter().map(|c| (c, ext.clone())));
            }
            cases.push((cmds, ext));
        }
    }
    quiet_panics();
    for (k, (cmds, ext)) in cases.iter().enumerate().skip(start) {
        println!("start {k}");
        // More octaves than the renderer now allows ran for hours or exhausted memory before.
        if decode(cmds).is_ok_and(|s| huge_octaves(&s.ops)) {
            println!("case {k}: octaves");
            continue;
        }
        let externals: Vec<External> = ext
            .iter()
            .map(|(b, px)| External {
                rgba: px,
                bounds: *b,
            })
            .collect();
        let mut line = format!("case {k}:");
        for q in [Quality::Fast, Quality::Turbo, Quality::Exact] {
            let r = catch_unwind(AssertUnwindSafe(|| render(cmds, q, &externals)));
            line += &match r {
                Err(_) => " panic".to_string(),
                Ok(Err(e)) => format!(" err({e})"),
                Ok(Ok(img)) => {
                    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
                    for &b in img.rgba.iter().chain(&img.width.to_le_bytes()) {
                        h = (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
                    }
                    format!(" {h:016x}")
                }
            };
        }
        println!("{line}");
    }
}
