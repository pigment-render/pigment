//! Strips against the whole frame: for each SVG file, renders the whole picture and then the
//! same picture as `k` strips (`pigment_render::render_rows`), and prints, for Fast and Turbo,
//! how far the stitched strips are from the whole render (pixels that differ, the largest channel
//! difference) and the time of the whole render against the costliest strip.
//!
//! ```sh
//! cargo run --release -p pigment-svg --example strips -- [--strips 16] [--rounds 3] a.svg b.svg ...
//! ```

use std::time::Instant;

use pigment_render::Quality;

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

/// `h` split into `k` strips of whole multiples of 32 rows (the last takes the rest), as
/// `@pigment/render`'s `splitRows`.
fn split(h: u32, k: u32) -> Vec<(u32, u32)> {
    let per = h.div_ceil(k).div_ceil(32) * 32;
    let mut out = Vec::new();
    let mut y = 0;
    while y < h {
        out.push((y, (y + per).min(h)));
        y += per;
    }
    out
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut take = |flag: &str, default: u32| -> u32 {
        match args.iter().position(|a| a == flag) {
            Some(i) => {
                let v = args[i + 1].parse().expect("a number");
                args.drain(i..=i + 1);
                v
            }
            None => default,
        }
    };
    let k = take("--strips", 16);
    let rounds = take("--rounds", 3) as usize;
    println!(
        "{:<28} {:>5}  {:>9} {:>9} {:>6}  {:>9} {:>9} {:>6}",
        "file", "q", "whole ms", "strip ms", "ratio", "diff px", "max diff", "strips"
    );
    for path in &args {
        let text = std::fs::read_to_string(path).expect("read");
        let c = pigment_svg::convert(&text).expect("convert");
        let name = std::path::Path::new(path)
            .file_stem()
            .map_or(path.clone(), |s| s.to_string_lossy().into_owned());
        for (label, q) in [("fast", Quality::Fast), ("turbo", Quality::Turbo)] {
            let whole_t = median(
                (0..rounds)
                    .map(|_| {
                        let t = Instant::now();
                        std::hint::black_box(pigment_render::render(&c.commands, q, &[]).unwrap());
                        t.elapsed().as_secs_f64() * 1e3
                    })
                    .collect(),
            );
            let whole = pigment_render::render(&c.commands, q, &[]).unwrap();
            let rows = split(whole.height, k);
            let mut stitched = Vec::with_capacity(whole.rgba.len());
            let mut worst = 0.0f64;
            for &r in &rows {
                let t = median(
                    (0..rounds)
                        .map(|_| {
                            let t = Instant::now();
                            std::hint::black_box(
                                pigment_render::render_rows(&c.commands, q, &[], r).unwrap(),
                            );
                            t.elapsed().as_secs_f64() * 1e3
                        })
                        .collect(),
                );
                worst = worst.max(t);
                stitched.extend(
                    pigment_render::render_rows(&c.commands, q, &[], r)
                        .unwrap()
                        .rgba,
                );
            }
            let (mut px, mut max, mut at) = (0usize, 0u8, None);
            for (i, (a, b)) in whole.rgba.chunks(4).zip(stitched.chunks(4)).enumerate() {
                let d = a.iter().zip(b).map(|(x, y)| x.abs_diff(*y)).max().unwrap();
                if d > 0 {
                    px += 1;
                    if d > max {
                        max = d;
                        at = Some((i as u32 % whole.width, i as u32 / whole.width));
                    }
                }
            }
            let at = at.map_or(String::new(), |(x, y)| format!(" at ({x}, {y})"));
            println!(
                "{name:<28} {label:>5}  {whole_t:>9.2} {worst:>9.2} {:>6.2}  {px:>9} {max:>9} {:>6}{at}",
                worst / whole_t,
                rows.len()
            );
        }
    }
}
