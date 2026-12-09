//! Debug aid: convert one SVG, print its warnings and decoded commands, and write
//! `<out>-pigment.png` and `<out>-resvg.png`.
//!
//! ```sh
//! cargo run --release -p pigment-svg --example one -- file.svg /tmp/out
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
    println!("{:#?}", cmd::decode(&c.commands).expect("decode").ops);
    let img = render(&c.commands, Quality::Fast, &[]).expect("render");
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
}
