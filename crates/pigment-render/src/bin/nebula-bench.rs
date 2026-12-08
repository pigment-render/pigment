//! The first speed gate: the nebula `violet` scene at 1920 x 1080, drawn in Fast and Exact and
//! encoded as PNG (both modes). Prints the median of 9 runs after 2 warmups, the time each part
//! of the scene adds, and how close Fast is to Exact. Turbo is timed too (reported, not gated).
//!
//! `cargo run --release --bin nebula-bench` (exits with status 1 when the gate fails)

use std::hint::black_box;
use std::time::Instant;

use pigment_render::encode::{EncodeMode, encode_png};
use pigment_render::scenes::{NebulaParts, nebula_violet, nebula_violet_parts};
use pigment_render::{Image, Quality, render};

const W: u32 = 1920;
const H: u32 = 1080;
const WARMUPS: usize = 2;
const RUNS: usize = 9;
/// Fast draw + encode must fit in this (native, release).
const GATE_MS: f64 = 60.0;

/// The median wall time of `f` in milliseconds, after the warmups.
fn median_ms(mut f: impl FnMut()) -> f64 {
    for _ in 0..WARMUPS {
        f();
    }
    let mut t: Vec<f64> = (0..RUNS)
        .map(|_| {
            let start = Instant::now();
            f();
            start.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    t.sort_by(f64::total_cmp);
    t[RUNS / 2]
}

fn draw(cmds: &[u8], q: Quality) -> Image {
    render(cmds, q, &[]).expect("the nebula renders")
}

/// PSNR (dB), share within 2 and within 4 (worst channel per pixel) and the largest error.
fn fidelity(a: &[u8], b: &[u8]) -> (f64, f64, f64, u8) {
    let (mut se, mut w2, mut w4, mut max) = (0f64, 0usize, 0usize, 0u8);
    for (p, q) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0) {
        let worst = p
            .iter()
            .zip(q)
            .map(|(x, y)| x.abs_diff(*y))
            .max()
            .unwrap_or(0);
        for (x, y) in p.iter().zip(q) {
            let d = f64::from(x.abs_diff(*y));
            se += d * d;
        }
        w2 += usize::from(worst <= 2);
        w4 += usize::from(worst <= 4);
        max = max.max(worst);
    }
    let px = a.len() / 4;
    let mse = se / a.len() as f64;
    let psnr = if mse == 0.0 {
        f64::INFINITY
    } else {
        10.0 * (255.0 * 255.0 / mse).log10()
    };
    (psnr, w2 as f64 / px as f64, w4 as f64 / px as f64, max)
}

fn main() {
    let scene = nebula_violet(W, H);
    println!("nebula violet {W}x{H}, median of {RUNS} after {WARMUPS} warmups (ms)");

    let mut fast_img = None;
    let mut exact_img = None;
    let fast = median_ms(|| fast_img = Some(black_box(draw(&scene.cmds, Quality::Fast))));
    let exact = median_ms(|| exact_img = Some(black_box(draw(&scene.cmds, Quality::Exact))));
    let (fast_img, exact_img) = (fast_img.expect("ran"), exact_img.expect("ran"));

    let encode = |img: &Image, mode| {
        median_ms(|| {
            black_box(encode_png(&img.rgba, img.width, img.height, false, mode).unwrap());
        })
    };
    let fast_small = encode(&fast_img, EncodeMode::Small);
    let fast_speed = encode(&fast_img, EncodeMode::Speed);
    let exact_small = encode(&exact_img, EncodeMode::Small);
    let exact_speed = encode(&exact_img, EncodeMode::Speed);
    let size = |img: &Image, mode| {
        encode_png(&img.rgba, img.width, img.height, false, mode)
            .unwrap()
            .len()
    };

    println!(
        "Fast : draw {fast:7.1}  encode Small {fast_small:6.1} ({} KB)  Speed {fast_speed:6.1} ({} KB)",
        size(&fast_img, EncodeMode::Small) / 1024,
        size(&fast_img, EncodeMode::Speed) / 1024,
    );
    println!(
        "Exact: draw {exact:7.1}  encode Small {exact_small:6.1} ({} KB)  Speed {exact_speed:6.1} ({} KB)",
        size(&exact_img, EncodeMode::Small) / 1024,
        size(&exact_img, EncodeMode::Speed) / 1024,
    );

    // What each part adds: the scene drawn with the parts so far, minus the one before.
    println!("per part (draw ms added, Fast / Exact):");
    type Step = (&'static str, fn(&mut NebulaParts));
    let steps: [Step; 5] = [
        ("haze (blur group)", |p| p.haze = true),
        ("gas (noise layers)", |p| p.gas = true),
        ("core", |p| p.core = true),
        ("stars", |p| p.stars = true),
        ("grain", |p| p.grain = true),
    ];
    let mut parts = NebulaParts::SKY;
    let time = |parts: NebulaParts, q| {
        let s = nebula_violet_parts(W, H, parts);
        median_ms(|| {
            black_box(draw(&s.cmds, q));
        })
    };
    let (mut prev_f, mut prev_e) = (time(parts, Quality::Fast), time(parts, Quality::Exact));
    println!("  {:<20} {prev_f:7.1} / {prev_e:7.1}", "sky + background");
    for (name, add) in steps {
        add(&mut parts);
        let (f, e) = (time(parts, Quality::Fast), time(parts, Quality::Exact));
        println!("  {name:<20} {:7.1} / {:7.1}", f - prev_f, e - prev_e);
        (prev_f, prev_e) = (f, e);
    }

    let (psnr, w2, w4, max) = fidelity(&fast_img.rgba, &exact_img.rgba);
    println!(
        "Fast vs Exact: PSNR {psnr:.2} dB, {:.3}% within ±2, {:.3}% within ±4, max error {max}",
        w2 * 100.0,
        w4 * 100.0
    );

    // Turbo (opt in, Task 11 round 4): reported, not gated.
    let mut turbo_img = None;
    let turbo = median_ms(|| turbo_img = Some(black_box(draw(&scene.cmds, Quality::Turbo))));
    let turbo_img = turbo_img.expect("ran");
    println!(
        "Turbo: draw {turbo:7.1}  encode Small {:6.1} ({} KB)  Speed {:6.1} ({} KB)",
        encode(&turbo_img, EncodeMode::Small),
        size(&turbo_img, EncodeMode::Small) / 1024,
        encode(&turbo_img, EncodeMode::Speed),
        size(&turbo_img, EncodeMode::Speed) / 1024,
    );
    let (psnr, w2, w4, max) = fidelity(&turbo_img.rgba, &exact_img.rgba);
    println!(
        "Turbo vs Exact: PSNR {psnr:.2} dB, {:.3}% within ±2, {:.3}% within ±4, max error {max}",
        w2 * 100.0,
        w4 * 100.0
    );

    let mut pass = true;
    for (name, enc) in [("Small", fast_small), ("Speed", fast_speed)] {
        let total = fast + enc;
        let verdict = if total <= GATE_MS { "PASS" } else { "FAIL" };
        pass &= total <= GATE_MS;
        println!("gate: Fast draw + encode {name} = {total:.1} ms (<= {GATE_MS} ms): {verdict}");
    }
    if !pass {
        std::process::exit(1);
    }
}
