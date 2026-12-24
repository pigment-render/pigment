//! Stage 2 row windowing: a strip (`render_rows`) draws only its rows, in every quality, and
//! still gives the whole render's rows. Shapes that cross a strip's edge are clipped and walked as
//! in the whole frame (`raster::Uncut`): filled curves, rings, thin and sub-pixel strokes (the
//! hairline stroker), dashed arcs, a mask, a blur and stitched noise. Exact bytes where nothing
//! rounds differently; within 12 levels otherwise (docs/svg/README.md, "Strips").

use pigment_render::{Quality, render, render_rows};

/// Splits of `h` rows: thirds, 32-row bands, and cuts one row either side of a band edge.
fn splits(h: u32) -> Vec<Vec<(u32, u32)>> {
    let cut = |c: &[u32]| {
        let mut out = Vec::new();
        let mut a = 0;
        for &y in c.iter().filter(|&&y| y > 0 && y < h).chain([h].iter()) {
            if y > a {
                out.push((a, y));
                a = y;
            }
        }
        out
    };
    vec![
        cut(&[h / 3, 2 * h / 3]),
        cut(&(1..h.div_ceil(32)).map(|i| i * 32).collect::<Vec<_>>()),
        cut(&[31, 33, 95, 97, h / 2 - 1, h / 2 + 1]),
    ]
}

/// The largest difference of any strip's byte from the whole render's.
fn worst(svg: &str, q: Quality) -> u8 {
    let c = pigment_svg::convert(svg).unwrap();
    let whole = render(&c.commands, q, &[]).unwrap();
    let stride = whole.width as usize * 4;
    let mut max = 0u8;
    for split in splits(whole.height) {
        for (y0, y1) in split {
            let got = render_rows(&c.commands, q, &[], (y0, y1)).unwrap();
            let want = &whole.rgba[y0 as usize * stride..y1 as usize * stride];
            assert_eq!(got.rgba.len(), want.len());
            for (a, b) in got.rgba.iter().zip(want) {
                max = max.max(a.abs_diff(*b));
            }
        }
    }
    max
}

const HEAD: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="400" height="384"><rect width="400" height="384" fill="#123"/>"##;

#[test]
fn shapes_across_strip_edges_match_the_whole_render() {
    let exact = [
        (
            "filled circle",
            r##"<circle cx="200" cy="190" r="170.3" fill="#fa3" fill-opacity="0.7"/>"##,
        ),
        (
            "ring",
            r##"<circle cx="200" cy="190" r="170.3" fill="none" stroke="#fa3" stroke-width="3"/>"##,
        ),
        (
            "curve",
            r##"<path d="M10 10 C 300 50, 50 300, 390 370" fill="none" stroke="#fff" stroke-width="1.5"/>"##,
        ),
        (
            "triangle",
            r##"<path d="M50.4 216V86.4L180 216Z" fill="#f4b400"/>"##,
        ),
        (
            "hairline",
            r##"<path d="M95.8 87.81L13.13 148.85" stroke="#fff" stroke-width="0.76"/>"##,
        ),
        (
            "sub-pixel stroke",
            r##"<path d="M141.16 6.61L330.39 333.85" stroke="#ffd98a" stroke-width="0.99" stroke-opacity="0.2" stroke-linecap="round"/>"##,
        ),
        (
            "masked stroke",
            r##"<defs><mask id="m" maskUnits="userSpaceOnUse" x="0" y="0" width="400" height="384"><rect width="400" height="384" fill="#fff"/></mask></defs><g mask="url(#m)"><path d="M95.8 87.81L13.13 148.85" stroke="#fff" stroke-width="2"/></g>"##,
        ),
    ];
    for (what, body) in exact {
        let svg = format!("{HEAD}{body}</svg>");
        for q in [Quality::Fast, Quality::Turbo, Quality::Exact] {
            assert_eq!(worst(&svg, q), 0, "{what} {q:?}");
        }
    }
    let near = [
        ("dashed arcs", r##"<defs><linearGradient id="g" gradientUnits="userSpaceOnUse" x1="20" y1="0" x2="380" y2="0"><stop offset="0" stop-color="#ffb877"/><stop offset="1" stop-color="#ffb877" stop-opacity="0.2"/></linearGradient></defs><g transform="rotate(0.34 200 190)">"##.to_string() + &(0..12).map(|i| format!(r##"<path d="M{} 190A{} {} 0 0 1 {} 190" fill="none" stroke="url(#g)" stroke-width="{}" stroke-dasharray="57.97 6.85" stroke-dashoffset="{}"/>"##, 20 + 10 * i, 180 - 10 * i, 60 + 9 * i, 380 - 10 * i, 0.6 + 0.12 * i as f32, 13 * i)).collect::<String>() + "</g>"),
        ("blur", r##"<defs><filter id="b" x="-50%" y="-50%" width="200%" height="200%"><feGaussianBlur stdDeviation="9"/></filter></defs><g filter="url(#b)"><circle cx="200" cy="190" r="120" fill="none" stroke="#ff8a2a" stroke-width="30"/></g>"##.to_string()),
        ("grain", r##"<filter id="n" x="0" y="0" width="100%" height="100%"><feTurbulence type="fractalNoise" baseFrequency="0.85" numOctaves="2" stitchTiles="stitch"/><feColorMatrix values="0 0 0 0 0.5 0 0 0 0 0.5 0 0 0 0 0.5 0 0 0 0.3 0"/></filter><rect width="400" height="384" filter="url(#n)"/>"##.to_string()),
    ];
    for (what, body) in near {
        let svg = format!("{HEAD}{body}</svg>");
        for q in [Quality::Fast, Quality::Turbo, Quality::Exact] {
            let w = worst(&svg, q);
            assert!(w <= 12, "{what} {q:?}: off by {w}");
        }
    }
}
