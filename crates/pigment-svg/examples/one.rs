//! Debug aid: convert one SVG, print its warnings and decoded commands, and write
//! `<out>-pigment.png` and `<out>-resvg.png`.
//!
//! ```sh
//! cargo run --release -p pigment-svg --example one -- file.svg /tmp/out [exact]
//! ```

use pigment_render::encode::{EncodeMode, encode_png};
use pigment_render::{Quality, cmd, render};
use resvg::{tiny_skia, usvg};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let text = std::fs::read_to_string(&args[1]).expect("read the SVG");
    let out = args.get(2).cloned().unwrap_or_else(|| "out".into());
    let c = pigment_svg::convert(&text).expect("convert");
    println!("warnings: {:?}", c.warnings);
    if std::env::var_os("PIGMENT_SVG_DUMP").is_some() {
        println!("{:#?}", cmd::decode(&c.commands).expect("decode").ops);
    }
    let quality = match args.get(3).map(String::as_str) {
        Some("exact") => Quality::Exact,
        _ => Quality::Fast,
    };
    let img = render(&c.commands, quality, &[]).expect("render");
    let png = encode_png(&img.rgba, img.width, img.height, true, EncodeMode::Small).expect("png");
    std::fs::write(format!("{out}-pigment.png"), png).expect("write");
    let tree = usvg::Tree::from_str(&text, &usvg::Options::default()).expect("resvg parses");
    let size = tree.size().to_int_size();
    let mut pm = tiny_skia::Pixmap::new(size.width(), size.height()).expect("size");
    resvg::render(&tree, tiny_skia::Transform::identity(), &mut pm.as_mut());
    let png = encode_png(
        pm.data(),
        size.width(),
        size.height(),
        true,
        EncodeMode::Small,
    )
    .expect("png");
    std::fs::write(format!("{out}-resvg.png"), png).expect("write");
    let (mut worst, mut n2, mut sq) = (0u8, 0usize, 0f64);
    for (a, b) in img
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(pm.data().as_chunks::<4>().0)
    {
        let w = (0..4).map(|i| a[i].abs_diff(b[i])).max().unwrap_or(0);
        sq += (0..4)
            .map(|i| f64::from(a[i].abs_diff(b[i])).powi(2))
            .sum::<f64>();
        worst = worst.max(w);
        n2 += usize::from(w <= 2);
    }
    let px = img.rgba.len() / 4;
    if std::env::var_os("PIGMENT_SVG_DUMP").is_some() {
        let w = img.width as usize;
        let bad = img
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(pm.data().as_chunks::<4>().0)
            .enumerate();
        for (i, (a, b)) in bad
            .filter(|(_, (a, b))| (0..4).any(|k| a[k].abs_diff(b[k]) > 16))
            .take(12)
        {
            println!("({}, {}): pigment {a:?} resvg {b:?}", i % w, i / w);
        }
    }
    println!(
        "max error {worst}, within ±2 {:.4}, PSNR {:.2}",
        n2 as f64 / px as f64,
        10.0 * (65025.0 / (sq / (px * 4) as f64)).log10()
    );
}
