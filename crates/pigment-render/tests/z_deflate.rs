//! Round 14 track Z: the "small" PNG encode (Pigment's own deflate) against the `png` crate's
//! `Compression::Fast` (adaptive filtering and fdeflate), which it replaced.
//!
//! The decoded pixels must be identical, and the file at most 3% larger, on the crate's nebula
//! scenes. `z_measure` (ignored) checks the pixels over raw RGBA dumps of the benchmark scenes
//! in `$Z_PX_DIR` (files `<name>_<w>x<h>.rgba`, optionally filtered by `$Z_FILTER`) and prints
//! both sizes and native times.

use pigment_render::encode::{EncodeMode, encode_png};
use pigment_render::{Quality, render, scenes};
use std::time::Instant;

/// The `png` crate's "small" PNG, as Pigment wrote it before round 14.
fn png_crate(rgba: &[u8], w: u32, h: u32, alpha: bool) -> Vec<u8> {
    let mut data = Vec::with_capacity(rgba.len());
    for p in rgba.as_chunks::<4>().0 {
        if alpha {
            // Only opaque inputs are compared here, so demultiplying is the identity.
            assert_eq!(p[3], 255);
            data.extend_from_slice(p);
        } else {
            data.extend_from_slice(&p[..3]);
        }
    }
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w, h);
    enc.set_color(if alpha {
        png::ColorType::Rgba
    } else {
        png::ColorType::Rgb
    });
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Fast);
    let mut wr = enc.write_header().unwrap();
    wr.write_image_data(&data).unwrap();
    wr.finish().unwrap();
    out
}

fn decode(png: &[u8]) -> Vec<u8> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(png));
    dec.set_limits(png::Limits { bytes: 1 << 30 });
    let mut r = dec.read_info().unwrap();
    let mut buf = vec![0; r.output_buffer_size().unwrap()];
    let info = r.next_frame(&mut buf).unwrap();
    buf.truncate(info.buffer_size());
    buf
}

/// Ours and the `png` crate's: the same pixels, and ours at most 3% larger. Returns both sizes.
fn compare(name: &str, rgba: &[u8], w: u32, h: u32, alpha: bool) -> (usize, usize) {
    let ours = encode_png(rgba, w, h, alpha, EncodeMode::Small).unwrap();
    let theirs = png_crate(rgba, w, h, alpha);
    assert!(decode(&ours) == decode(&theirs), "{name}: pixels differ");
    assert!(
        ours.len() * 100 <= theirs.len() * 103,
        "{name}: {} bytes, png crate {}",
        ours.len(),
        theirs.len()
    );
    (ours.len(), theirs.len())
}

#[test]
fn small_png_matches_the_png_crate_within_3_percent() {
    for (name, s) in [
        ("violet 640x360", scenes::nebula_violet(640, 360)),
        ("violet 1001x667", scenes::nebula_violet(1001, 667)),
    ] {
        for q in [Quality::Fast, Quality::Turbo] {
            let img = render(&s.cmds, q, &[]).unwrap();
            for alpha in [false, true] {
                compare(name, &img.rgba, img.width, img.height, alpha);
            }
        }
    }
}

#[test]
#[ignore = "measurement: needs Z_PX_DIR"]
fn z_measure() {
    let dir = std::env::var("Z_PX_DIR").expect("Z_PX_DIR");
    let filter = std::env::var("Z_FILTER").unwrap_or_default();
    let mut names: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.ends_with(".rgba") && n.contains(&filter))
        .collect();
    names.sort();
    let (mut to, mut tt) = (0, 0);
    for n in names {
        let dims = n.rsplit('_').next().unwrap().trim_end_matches(".rgba");
        let (w, h) = dims.split_once('x').unwrap();
        let (w, h): (u32, u32) = (w.parse().unwrap(), h.parse().unwrap());
        let rgba = std::fs::read(format!("{dir}/{n}")).unwrap();
        let ours = encode_png(&rgba, w, h, false, EncodeMode::Small).unwrap();
        let theirs = png_crate(&rgba, w, h, false);
        assert!(decode(&ours) == decode(&theirs), "{n}: pixels differ");
        let (o, t) = (ours.len(), theirs.len());
        let time = |f: &dyn Fn() -> Vec<u8>| {
            let mut v: Vec<f64> = (0..7)
                .map(|_| {
                    let t = Instant::now();
                    std::hint::black_box(f());
                    t.elapsed().as_secs_f64() * 1e3
                })
                .collect();
            v.sort_by(f64::total_cmp);
            v[3]
        };
        let mo = time(&|| encode_png(&rgba, w, h, false, EncodeMode::Small).unwrap());
        let mt = time(&|| png_crate(&rgba, w, h, false));
        println!(
            "{n:42} ours {o:9} png {t:9} {:+6.2}%  ours {mo:6.2} ms  png {mt:6.2} ms",
            (o as f64 / t as f64 - 1.0) * 100.0
        );
        (to, tt) = (to + o, tt + t);
    }
    println!(
        "total ours {to} png {tt} {:+.2}%",
        (to as f64 / tt as f64 - 1.0) * 100.0
    );
}
