//! Parse speed: pigment-svg's `convert` (XML, styles, command buffer) against usvg's
//! `Tree::from_str` (XML, styles, its render tree), interleaved, median of the rounds.
//!
//! With no file, it times the nebula-like scene of `tests/support/nebula.rs` at 1080p and 4K
//! (1,810 stars, as many circles as Seedwall's nebula), so the figures reproduce from the repo:
//!
//! ```sh
//! cargo run --release -p pigment-svg --example speed            # generated scenes
//! cargo run --release -p pigment-svg --example speed -- file.svg [rounds]
//! ```

use std::time::Instant;

use resvg::usvg;

#[path = "../tests/support/nebula.rs"]
mod support;

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

fn time(name: &str, text: &str, rounds: usize) {
    let opt = usvg::Options::default();
    // Warm up both.
    for _ in 0..5 {
        std::hint::black_box(pigment_svg::convert(text).expect("convert"));
        std::hint::black_box(usvg::Tree::from_str(text, &opt).expect("usvg"));
    }
    let (mut ours, mut theirs) = (Vec::new(), Vec::new());
    for i in 0..rounds {
        // Alternate which goes first, so drift hits both alike.
        for k in 0..2 {
            if (i + k) % 2 == 0 {
                let t = Instant::now();
                std::hint::black_box(pigment_svg::convert(text).expect("convert"));
                ours.push(t.elapsed().as_secs_f64() * 1e3);
            } else {
                let t = Instant::now();
                std::hint::black_box(usvg::Tree::from_str(text, &opt).expect("usvg"));
                theirs.push(t.elapsed().as_secs_f64() * 1e3);
            }
        }
    }
    let c = pigment_svg::convert(text).expect("convert");
    let (o, t) = (median(&mut ours), median(&mut theirs));
    println!(
        "{name}: {} bytes, {rounds} rounds; pigment-svg {o:.3} ms (min {:.3}), usvg {t:.3} ms (min {:.3}), {:.1}x; command buffer {} bytes, {} warnings",
        text.len(),
        ours[0],
        theirs[0],
        t / o,
        c.commands.len(),
        c.warnings.len()
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let rounds: usize = args.get(2).and_then(|r| r.parse().ok()).unwrap_or(60);
    match args.get(1) {
        Some(path) => {
            let text = std::fs::read_to_string(path).expect("read the SVG");
            time(path, &text, rounds);
        }
        None => {
            for (name, w, h) in [
                ("nebula-like 1080p", 1920, 1080),
                ("nebula-like 4K", 3840, 2160),
            ] {
                time(name, &support::nebula(w, h, 1810), rounds);
            }
        }
    }
}
