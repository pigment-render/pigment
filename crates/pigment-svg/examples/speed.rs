//! Parse speed: pigment-svg's `convert` (XML, styles, command buffer) against usvg's
//! `Tree::from_str` (XML, styles, its render tree), interleaved, median of the rounds.
//!
//! ```sh
//! cargo run --release -p pigment-svg --example speed -- file.svg [rounds]
//! ```

use std::time::Instant;

use resvg::usvg;

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let text = std::fs::read_to_string(&args[1]).expect("read the SVG");
    let rounds: usize = args.get(2).and_then(|r| r.parse().ok()).unwrap_or(60);
    let opt = usvg::Options::default();
    // Warm up both.
    for _ in 0..5 {
        std::hint::black_box(pigment_svg::convert(&text).expect("convert"));
        std::hint::black_box(usvg::Tree::from_str(&text, &opt).expect("usvg"));
    }
    let (mut ours, mut theirs) = (Vec::new(), Vec::new());
    for i in 0..rounds {
        // Alternate which goes first, so drift hits both alike.
        for k in 0..2 {
            if (i + k) % 2 == 0 {
                let t = Instant::now();
                std::hint::black_box(pigment_svg::convert(&text).expect("convert"));
                ours.push(t.elapsed().as_secs_f64() * 1e3);
            } else {
                let t = Instant::now();
                std::hint::black_box(usvg::Tree::from_str(&text, &opt).expect("usvg"));
                theirs.push(t.elapsed().as_secs_f64() * 1e3);
            }
        }
    }
    let c = pigment_svg::convert(&text).expect("convert");
    let (o, t) = (median(&mut ours), median(&mut theirs));
    println!(
        "{}: {} bytes, {} rounds; pigment-svg {o:.3} ms (min {:.3}), usvg {t:.3} ms (min {:.3}), {:.1}x; command buffer {} bytes",
        args[1],
        text.len(),
        rounds,
        ours[0],
        theirs[0],
        t / o,
        c.commands.len()
    );
}
