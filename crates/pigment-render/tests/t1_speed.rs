//! Round 19 track T1's timing loop (ignored; run by hand): at 1920 x 1080 in Turbo, the nebula
//! violet, the same scene with only its stars, 32 star glows alone (radial ellipses 15 to 30
//! pixels in radius) and 1,777 star dots alone (solid circles 0.4 to 3 pixels in radius), each
//! drawn `T1_RUNS` times (default 21) after 3 warm-ups; prints the minimum and median draw time,
//! and with `--features profile` each stage's median. `T1_SCENE` picks one. The same file runs on
//! a baseline checkout for an A/B.
//!
//! `cargo test --release -p pigment-render --features profile --test t1_speed -- --ignored --nocapture`

use std::time::Instant;

use pigment_render::rng::Rng;
use pigment_render::scenes::{Dual, DualPaint, NebulaParts, nebula_violet, nebula_violet_parts};
use pigment_render::{Quality, render};

fn time(name: &str, cmds: &[u8], q: Quality) {
    let runs: usize = std::env::var("T1_RUNS")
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
    let stars = nebula_violet_parts(
        1920,
        1080,
        NebulaParts {
            stars: true,
            ..NebulaParts::SKY
        },
    )
    .cmds;
    let mut rng = Rng::new(3.0);
    let glow = DualPaint::RadialBox {
        cx: 0.5,
        cy: 0.5,
        r: 0.5,
        stops: vec![
            (0.0, 0xffffff, 0.9),
            (0.12, 0xfff4e8, 0.35),
            (1.0, 0xfff4e8, 0.0),
        ],
    };
    let (mut glows, mut dots) = (Dual::new(1920, 1080), Dual::new(1920, 1080));
    for _ in 0..32 {
        let (x, y) = (rng.range(40.0, 1880.0), rng.range(40.0, 1040.0));
        let r = rng.range(15.0, 30.0) as f32;
        glows.ellipse(x as f32, y as f32, r, r, &glow, 0.5, None);
    }
    for _ in 0..1777 {
        let (x, y) = (rng.range(10.0, 1910.0), rng.range(10.0, 1070.0));
        let (r, op) = (rng.range(0.4, 3.0) as f32, rng.range(0.15, 0.8) as f32);
        let paint = DualPaint::Solid(0xfff4e8, 1.0);
        dots.ellipse(x as f32, y as f32, r, r, &paint, op, None);
    }
    let (glows, dots) = (glows.finish().cmds, dots.finish().cmds);
    let only = std::env::var("T1_SCENE").ok();
    for (name, cmds) in [
        ("nebula", &nebula),
        ("stars", &stars),
        ("glows", &glows),
        ("dots", &dots),
    ] {
        if only.as_deref().is_some_and(|o| o != name) {
            continue;
        }
        time(name, cmds, Quality::Turbo);
    }
}
