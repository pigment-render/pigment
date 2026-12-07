//! The ported proof-of-concept core: rng, turbulence, blur and PNG encoding.
//! The rng, turbulence and box-blur assertions are the POC's (seedwall-fastpaint), moved here.

use pigment_render::blur::{box_radii, gaussian, iir};
use pigment_render::encode::{EncodeMode, encode_png};
use pigment_render::rng::Rng;
use pigment_render::turb::{ReferenceTurbulence, Turbulence};
use resvg::tiny_skia;
use resvg::usvg;

#[test]
fn rng_matches_seedwall() {
    // Values printed by Seedwall's createRng(7) in Node.
    let mut r = Rng::new(7.0);
    let want = [
        0.011704753153026104,
        0.06195825757458806,
        0.97690763277933,
        0.6990287057124078,
        0.5214452685322613,
    ];
    for w in want {
        assert_eq!(r.next(), w);
    }
    let mut q = Rng::new(12.0);
    assert_eq!(q.next(), 0.2881509135477245);
}

#[test]
#[allow(clippy::needless_range_loop)] // POC assertions, verbatim.
fn turbulence_matches_resvg_reference() {
    // four_lane_matches_reference
    let t = Turbulence::new(8275);
    let reference = ReferenceTurbulence::new(8275);
    let mut worst = 0f64;
    for i in 0..2000 {
        let (x, y) = ((i * 37 % 1920) as f64, (i * 91 % 1080) as f64);
        for (freq, oct, fractal) in [(0.004546, 2, true), (0.006173, 4, false)] {
            let got = t.turb4(x, y, (freq, freq), oct, fractal, None);
            for ch in 0..4 {
                let want = reference.sample(ch, x, y, freq, oct, fractal);
                worst = worst.max((got[ch] as f64 - want).abs());
            }
        }
    }
    // Well under one u8 step (1/255 = 0.0039) after scaling.
    assert!(worst < 2e-5, "worst {worst}");

    // grid_tables_match_turb4
    let t = Turbulence::new(1749);
    let xs: Vec<f64> = (0..50).map(|i| 62.0 + i as f64 * 2.0 + 0.5).collect();
    let ys: Vec<f64> = (0..30).map(|j| j as f64 * 2.0 + 0.5).collect();
    let (xa, ya) = (
        t.axis(&xs, 0.006173, 4, true),
        t.axis(&ys, 0.006173, 4, false),
    );
    for (j, &y) in ys.iter().enumerate() {
        for (i, &x) in xs.iter().enumerate() {
            let a = t.sum_at::<false>(&xa, &ya, i, j);
            let b = t.turb4(x, y, (0.006173, 0.006173), 4, false, None);
            for k in 0..4 {
                assert!((a[k] - b[k]).abs() < 1e-6);
            }
        }
    }

    // seed_handling_matches_spec: non-positive seeds are mapped, not rejected.
    let _ = Turbulence::new(0);
    let _ = Turbulence::new(-5);

    // The f32 entry point is turb4 on the widened inputs.
    let t = Turbulence::new(8275);
    let (freq, stitch) = Turbulence::stitch_for(256.0, 256.0, (0.85, 0.85));
    for i in 0..200 {
        let (x, y) = ((i * 13 % 256) as f32 + 0.5, (i * 29 % 256) as f32 + 0.5);
        for (f, s) in [
            ([0.006173f32, 0.004546f32], None),
            ([freq.0 as f32, freq.1 as f32], Some(stitch)),
        ] {
            let got = t.sample(x, y, f, 3, i % 2 == 0, s);
            let want = t.turb4(
                x as f64,
                y as f64,
                (f[0] as f64, f[1] as f64),
                3,
                i % 2 == 0,
                s,
            );
            assert_eq!(got, want);
        }
    }
}

#[test]
fn blur_radii_match_resvg() {
    // radii_follow_resvg: sigma 8.64: w_ideal = sqrt(12*74.65/5)+1 = 14.39 -> wl 13, wu 15
    let r = box_radii(8.64);
    assert!(r.iter().all(|&x| x == 6 || x == 7));

    // blur_keeps_mass_away_from_edges_and_is_box_exact
    let (w, h) = (64, 64);
    let mut b = vec![0f32; w * h];
    b[32 * w + 32] = 1.0;
    let mut tmp = Vec::new();
    gaussian(&mut b, w, h, 3.0, &mut tmp);
    let sum: f32 = b.iter().sum();
    assert!((sum - 1.0).abs() < 1e-4, "{sum}");
    // Symmetric.
    assert!((b[32 * w + 30] - b[32 * w + 34]).abs() < 1e-6);

    // zero_padding_at_edges
    let (w, h) = (32, 32);
    let mut b = vec![1f32; w * h];
    let mut tmp = Vec::new();
    gaussian(&mut b, w, h, 2.0, &mut tmp);
    assert!(b[0] < 0.5 && (b[16 * w + 16] - 1.0).abs() < 1e-4);
}

const W: u32 = 48;
const H: u32 = 40;
const CONTENT: &str = r##"<rect x="8" y="6" width="14" height="20" fill="#ff8040"/>
<circle cx="32" cy="22" r="9.3" fill="#2060c0" fill-opacity="0.7"/>
<rect x="0" y="34" width="48" height="6" fill="#ffffff"/>
<rect x="40" y="0" width="8" height="8" fill="#10e070" fill-opacity="0.5"/>"##;

fn render_svg(svg: &str) -> Vec<u8> {
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).expect("svg");
    let mut pm = tiny_skia::Pixmap::new(W, H).expect("pixmap");
    resvg::render(&tree, tiny_skia::Transform::identity(), &mut pm.as_mut());
    pm.data().to_vec()
}

#[test]
fn small_std_uses_iir() {
    let head = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{W}" height="{H}">"#);
    let source = render_svg(&format!("{head}<g>{CONTENT}</g></svg>"));
    let blurred = render_svg(&format!(
        r#"{head}<filter id="b" filterUnits="userSpaceOnUse" x="0" y="0" width="{W}" height="{H}" color-interpolation-filters="sRGB"><feGaussianBlur stdDeviation="1.5"/></filter><g filter="url(#b)">{CONTENT}</g></svg>"#
    ));
    assert_ne!(source, blurred, "resvg applied no blur");

    let (w, h) = (W as usize, H as usize);
    let mut tmp = Vec::new();
    let mut worst = 0i32;
    for ch in 0..4 {
        let plane: Vec<f32> = source
            .iter()
            .skip(ch)
            .step_by(4)
            .map(|&v| v as f32 / 255.0)
            .collect();
        let mut a = plane.clone();
        iir(&mut a, w, h, 1.5);
        // `gaussian` is the single entry point: below sigma 2 it runs the IIR blur.
        let mut b = plane;
        gaussian(&mut b, w, h, 1.5, &mut tmp);
        assert_eq!(a, b);
        for (i, v) in a.iter().enumerate() {
            let got = (v * 255.0) as u8 as i32;
            let want = blurred[i * 4 + ch] as i32;
            worst = worst.max((got - want).abs());
        }
    }
    assert!(worst <= 1, "worst channel difference {worst}");
}

fn decode(png_bytes: &[u8]) -> (png::ColorType, u32, u32, Vec<u8>) {
    let mut reader = png::Decoder::new(std::io::Cursor::new(png_bytes))
        .read_info()
        .expect("png info");
    let mut buf = vec![0; reader.output_buffer_size().expect("size")];
    let info = reader.next_frame(&mut buf).expect("png frame");
    buf.truncate(info.buffer_size());
    (info.color_type, info.width, info.height, buf)
}

#[test]
fn png_roundtrip_both_modes() {
    let (w, h) = (37u32, 23u32);
    // Premultiplied RGBA: opaque pixels plus a band of partly transparent ones.
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let a = if y < 5 { (x * 7) as u8 } else { 255 };
            let c = |v: u32| ((v % 256) * a as u32 / 255) as u8;
            rgba.extend_from_slice(&[c(x * 9), c(y * 11), c(x * y), a]);
        }
    }
    let straight: Vec<u8> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| {
            let c = tiny_skia::PremultipliedColorU8::from_rgba(p[0], p[1], p[2], p[3])
                .expect("premultiplied")
                .demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    let rgb: Vec<u8> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect();

    for mode in [EncodeMode::Small, EncodeMode::Speed] {
        let (ct, dw, dh, data) = decode(&encode_png(&rgba, w, h, true, mode).unwrap());
        assert_eq!((ct, dw, dh), (png::ColorType::Rgba, w, h), "{mode:?}");
        assert_eq!(data, straight, "{mode:?} rgba");

        let (ct, dw, dh, data) = decode(&encode_png(&rgba, w, h, false, mode).unwrap());
        assert_eq!((ct, dw, dh), (png::ColorType::Rgb, w, h), "{mode:?}");
        assert_eq!(data, rgb, "{mode:?} rgb");
    }
}
