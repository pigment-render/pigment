//! Round 23 X2: one picture rendered in horizontal strips and stitched into one PNG.
//!
//! - `render_rows` gives the rows of `render` in every quality, for even and uneven splits of 1 to
//!   8 strips, at 1x1, odd sizes, a phone, 1080p and 4K, on the crate's nebula (whose coarse plan
//!   draws its suffix per band) and on the nebula with tall sparkles over it (a suffix drawn
//!   whole, as Seedwall's violet plans): within [`STRIP_MAX`] levels on at most 1% of the bytes
//!   (stage 2: a strip draws its own rows only, and geometry moved to the strip's rows rounds in
//!   `f32` where the whole frame's does not; see docs/svg/README.md, "Strips").
//! - `render_png_strip` strips stitched by `stitch_png` decode (the `png` crate, an inflate
//!   independent of the crate's) to the whole render within the same bound, "speed" and "small",
//!   alpha on and off; and `stitch_parts` with the strips' blocks between is the same file.
//! - The checksum combines match the checksums of the joined data.
//! - Bad rows, malformed or mismatched strips and bad command buffers are errors, not panics.

use pigment_render::builder::SceneBuilder;
use pigment_render::cmd::{DrawOpts, Paint, Segment, Shape};
use pigment_render::coarse::{Suffix, describe_for};
use pigment_render::encode::{
    EncodeMode, StripError, adler32, adler32_combine, crc32, crc32_combine, stitch_parts,
    stitch_png, strip_info,
};
use pigment_render::{Error, External, Quality, render, render_png_strip, render_rows, scenes};

const QUALITIES: [Quality; 3] = [Quality::Turbo, Quality::Fast, Quality::Exact];

/// The most a strip's byte may differ from the whole render's (see the module comment).
const STRIP_MAX: u8 = 12;

/// `got` is `want` within [`STRIP_MAX`] on at most 1% of the bytes: `None`, or what differs.
fn near(got: &[u8], want: &[u8]) -> Option<String> {
    if got.len() != want.len() {
        return Some(format!("{} bytes, want {}", got.len(), want.len()));
    }
    let (n, max) = got.iter().zip(want).fold((0usize, 0u8), |(n, m), (a, b)| {
        let d = a.abs_diff(*b);
        (n + usize::from(d > 0), m.max(d))
    });
    (max > STRIP_MAX || n * 100 > got.len()).then(|| format!("{n} bytes differ, by up to {max}"))
}

/// `n` even row ranges of `0..h` (fewer when `h < n`), as `h * i / n`.
fn even(h: u32, n: u32) -> Vec<(u32, u32)> {
    (0..n)
        .map(|i| (h * i / n, h * (i + 1) / n))
        .filter(|(a, b)| a < b)
        .collect()
}

/// Uneven splits: a one-row strip at each end, a cut one row off a 32-row band, thirds.
fn uneven(h: u32) -> Vec<Vec<(u32, u32)>> {
    let cuts = |c: &[u32]| -> Vec<(u32, u32)> {
        let mut v: Vec<u32> = c.iter().copied().filter(|&y| y > 0 && y < h).collect();
        v.sort_unstable();
        v.dedup();
        let mut out = Vec::new();
        let mut a = 0;
        for y in v.into_iter().chain([h]) {
            out.push((a, y));
            a = y;
        }
        out
    };
    vec![
        cuts(&[1, h.saturating_sub(1)]),
        cuts(&[31, 33, h / 3, h / 3 + 1, h.saturating_sub(2)]),
        cuts(&[h / 7, h / 2 + 5, h - h / 5]),
    ]
}

/// The nebula with tall four-point sparkles (taller than a band) over it, one across most band
/// edges: its coarse plan draws the suffix on a whole canvas, as Seedwall's violet does.
fn with_sparkles(w: u32, h: u32) -> Vec<u8> {
    let base = scenes::nebula_violet(w, h).cmds;
    let mut b = SceneBuilder::new(w, h);
    b.raw_ops(&base);
    let r = 60.0f32;
    for k in 0..8 {
        let cx = w as f32 * (0.1 + 0.11 * k as f32);
        let cy = h as f32 * (0.08 + 0.115 * k as f32) + 0.37 * k as f32;
        let a = r * 0.12;
        let path = vec![
            Segment::MoveTo(cx, cy - r),
            Segment::QuadTo(cx + a, cy - a, cx + r * 0.8, cy),
            Segment::QuadTo(cx + a, cy + a, cx, cy + r),
            Segment::QuadTo(cx - a, cy + a, cx - r * 0.8, cy),
            Segment::QuadTo(cx - a, cy - a, cx, cy - r),
            Segment::Close,
        ];
        b.fill(
            Shape::Path {
                segments: path,
                fill_rule: Default::default(),
            },
            Paint::Solid([1.0, 0.9, 0.97, 0.55]),
            DrawOpts {
                opacity: 1.0,
                transform: None,
            },
        );
    }
    b.finish()
}

/// Every strip of every split matches the whole render's rows.
fn check_rows(cmds: &[u8], q: Quality, splits: &[Vec<(u32, u32)>], what: &str) {
    check_rows_with(cmds, &[], q, splits, what);
}

/// [`check_rows`] with the scene's externals.
fn check_rows_with(
    cmds: &[u8],
    ext: &[External],
    q: Quality,
    splits: &[Vec<(u32, u32)>],
    what: &str,
) {
    let full = render(cmds, q, ext).unwrap();
    let stride = full.width as usize * 4;
    for split in splits {
        for &(y0, y1) in split {
            let got = render_rows(cmds, q, ext, (y0, y1)).unwrap();
            assert_eq!(
                (got.width, got.height),
                (full.width, y1 - y0),
                "{what} {q:?}"
            );
            let want = &full.rgba[y0 as usize * stride..y1 as usize * stride];
            if let Some(d) = near(&got.rgba, want) {
                panic!("{what} {q:?} rows {y0}..{y1}: {d}");
            }
        }
    }
}

fn all_splits(h: u32, ns: &[u32]) -> Vec<Vec<(u32, u32)>> {
    let mut s: Vec<_> = ns.iter().map(|&n| even(h, n)).collect();
    s.extend(uneven(h));
    s
}

#[test]
fn rows_match_the_full_render_small_and_odd_sizes() {
    for (w, h) in [(1, 1), (7, 5), (333, 191), (481, 271)] {
        let cmds = scenes::nebula_violet(w, h).cmds;
        for q in QUALITIES {
            check_rows(
                &cmds,
                q,
                &all_splits(h, &[1, 2, 3, 4, 5, 6, 7, 8]),
                &format!("{w}x{h}"),
            );
        }
    }
}

#[test]
fn rows_match_the_full_render_phone_and_1080p() {
    for (w, h) in [(390, 844), (1920, 1080)] {
        let cmds = scenes::nebula_violet(w, h).cmds;
        for q in QUALITIES {
            let ns: &[u32] = if q == Quality::Exact {
                &[3]
            } else {
                &[2, 3, 6, 8]
            };
            check_rows(&cmds, q, &all_splits(h, ns), &format!("{w}x{h}"));
        }
    }
}

#[test]
fn rows_match_the_full_render_4k() {
    let (w, h) = (3840, 2160);
    let cmds = scenes::nebula_violet(w, h).cmds;
    check_rows(
        &cmds,
        Quality::Turbo,
        &[even(h, 4), uneven(h)[1].clone()],
        "4K",
    );
    check_rows(&cmds, Quality::Fast, &[even(h, 3)], "4K");
}

#[test]
fn rows_match_the_full_render_with_the_suffix_drawn_whole() {
    for (w, h) in [(960, 540), (1920, 1080), (390, 844)] {
        let cmds = with_sparkles(w, h);
        for q in [Quality::Turbo, Quality::Fast] {
            let plan = describe_for(&cmds, q).unwrap().expect("a coarse plan");
            assert_eq!(
                plan.suffix,
                Suffix::Whole,
                "{w}x{h} {q:?}: the sparkles should make it whole"
            );
            check_rows(
                &cmds,
                q,
                &all_splits(h, &[2, 5, 6, 8]),
                &format!("sparkles {w}x{h}"),
            );
        }
        check_rows(
            &cmds,
            Quality::Exact,
            &[even(h, 3)],
            &format!("sparkles {w}x{h}"),
        );
    }
}

/// Seedwall's nebula (the crate's port, `pigment_render::nebula`) for `params` (`key\0value`
/// pairs over preset `preset`) at `w` x `h`, with each external slot given a patterned, partly
/// transparent image of its size.
fn seedwall(preset: &str, params: &str, w: u32, h: u32) -> (Vec<u8>, Vec<Vec<u8>>, Vec<[u32; 4]>) {
    use pigment_render::nebula::{Frame, Params, build};
    let mut p = Params::preset(preset).unwrap();
    p.apply(params).unwrap();
    let scene = build(&p, Frame::full(w, h)).unwrap();
    let mut pixels = Vec::new();
    let mut bounds = Vec::new();
    for (k, e) in scene.externals.iter().enumerate() {
        let [_, _, ew, eh] = e.bounds;
        let mut v = vec![0u8; (ew * eh * 4) as usize];
        for (i, px) in v.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = (i as u32 % ew, i as u32 / ew);
            let a = (((x * 7 + y * 13 + k as u32 * 31) % 256) as u8) | 1;
            let c = |m: u32| (((x * m + y) % 256) * u32::from(a) / 255) as u8;
            px.copy_from_slice(&[c(3), c(5), c(11), a]);
        }
        pixels.push(v);
        bounds.push(e.bounds);
    }
    (scene.cmds, pixels, bounds)
}

fn externals<'a>(pixels: &'a [Vec<u8>], bounds: &[[u32; 4]]) -> Vec<External<'a>> {
    pixels
        .iter()
        .zip(bounds)
        .map(|(p, b)| External {
            rgba: p,
            bounds: (b[0], b[1], b[2], b[3]),
        })
        .collect()
}

/// The noise box of a scene's noise layers op.
fn noise_box(cmds: &[u8]) -> pigment_render::cmd::Region {
    use pigment_render::cmd::{Op, decode};
    decode(cmds)
        .unwrap()
        .ops
        .into_iter()
        .find_map(|op| match op {
            Op::NoiseLayers { opts, .. } => Some(opts.region),
            _ => None,
        })
        .expect("a noise layers op")
}

/// The crate's nebula with its noise box moved to rows `y0..y1` (the box's four floats rewritten
/// in the command buffer): the gas then runs past the box's top and bottom edges inside the
/// canvas, so the blur's falloff at both edges (`fast::normalise_edges`, the box profile along y
/// that a strip cuts at its last row) lands inside strips.
fn with_inset_box(w: u32, h: u32, y0: f32, y1: f32) -> Vec<u8> {
    let mut cmds = scenes::nebula_violet(w, h).cmds;
    let r = noise_box(&cmds);
    let bytes = |r: [f32; 4]| r.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
    let old = bytes([r.x, r.y, r.w, r.h]);
    let at: Vec<usize> = (0..=cmds.len() - 16)
        .filter(|&i| cmds[i..i + 16] == old[..])
        .collect();
    assert_eq!(at.len(), 1, "the noise box's floats should occur once");
    cmds[at[0]..at[0] + 16].copy_from_slice(&bytes([r.x, y0, r.w, y1 - y0]));
    let r = noise_box(&cmds);
    assert_eq!((r.y, r.y + r.h), (y0, y1));
    cmds
}

/// Splits of `0..h` cut at `c` (cuts out of range dropped).
fn cuts_at(h: u32, c: &[u32]) -> Vec<(u32, u32)> {
    let mut v: Vec<u32> = c.iter().copied().filter(|&y| y > 0 && y < h).collect();
    v.sort_unstable();
    v.dedup();
    let mut out = Vec::new();
    let mut a = 0;
    for y in v.into_iter().chain([h]) {
        out.push((a, y));
        a = y;
    }
    out
}

/// Noise boxes inside the canvas, with strips ending inside the box, a row either side of its
/// edges, within the blur's reach above its bottom, and in the bands and side columns the edge
/// choices read (`fast::window_rows`):
///
/// - the crate's nebula with its noise box moved to rows 100..700 of 1080. A box that cuts the
///   gas inside the canvas is not smooth (`coarse::smooth`), so this noise is drawn at full
///   resolution after the cell prefix, in a whole suffix: strips of that path, and the case that
///   shows the box profile along y (`fast::EdgeProfiles`) is only cut on the cell grid at a box
///   edge at or past the canvas's (the strips at the top of the other tests check that cut);
/// - Seedwall's cloud (seed 3, scale 0.5), on the cells in Turbo, its box inset on every side;
/// - Seedwall's band (seeds 10 and 5, scale 0.5), on the cells in Turbo, inset at the top and
///   bottom and cut at the canvas's sides. Seed 5's gas meets the box's sides only in rows a
///   strip at 810..1080 does not otherwise make: the edge choice reads them through the
///   near-side columns (`RowWant::Cols`), and leaving those rows out changes row 817.
#[test]
fn rows_match_the_full_render_with_an_inset_noise_box() {
    let (w, h) = (1920, 1080);
    let mut scenes: Vec<(String, Vec<u8>)> = vec![(
        "nebula, box 100..700".into(),
        with_inset_box(w, h, 100.0, 700.0),
    )];
    for params in [
        "seed\0d:3\0scale\0d:0.5\0shape\0s:cloud",
        "seed\0d:10\0scale\0d:0.5\0shape\0s:band",
        "seed\0d:5\0scale\0d:0.5\0shape\0s:band",
    ] {
        scenes.push((
            params.replace('\0', " "),
            seedwall("violet", params, w, h).0,
        ));
    }
    for (what, cmds) in &scenes {
        let r = noise_box(cmds);
        assert!(
            r.y >= 80.0 && r.y + r.h <= 1000.0,
            "{what}: the noise box {}..{} should be inset",
            r.y,
            r.y + r.h
        );
        let (t, b) = (r.y as u32, (r.y + r.h) as u32);
        let mut splits = uneven(h);
        splits.extend((2..=12).map(|n| even(h, n)));
        for c in [
            &[b - 1, b, b + 1][..],
            &[b - 40, b + 2],
            &[b - 3, b - 2],
            &[b - 12, b - 11, b - 6, b - 5],
            &[b - 24, b - 20, b - 17],
            &[t - 1, t, t + 1, b - 1, b + 1, b + 7],
            &[t + 30, b - 1, b + 1, b + 60],
            &[b + 9, b + 10, b + 20, b + 21],
        ] {
            splits.push(cuts_at(h, c));
        }
        for q in [Quality::Turbo, Quality::Fast] {
            check_rows(cmds, q, &splits, &format!("inset {what}"));
        }
    }
}

/// A slice of Seedwall's presets in strips at small sizes, every row alignment (`h i / n`):
/// oled-quote (text externals over a masked gas) and milky-way, 390x844 and 333x191, Turbo and
/// Fast.
#[test]
fn rows_match_the_full_render_seedwall_presets_small() {
    for preset in ["oled-quote", "milky-way"] {
        for (w, h) in [(390, 844), (333, 191)] {
            let (cmds, pixels, bounds) = seedwall(preset, "", w, h);
            let ext = externals(&pixels, &bounds);
            let mut splits: Vec<Vec<(u32, u32)>> = (2..=12).map(|n| even(h, n)).collect();
            splits.extend(uneven(h));
            for q in [Quality::Turbo, Quality::Fast] {
                check_rows_with(&cmds, &ext, q, &splits, &format!("{preset} {w}x{h}"));
            }
        }
    }
}

/// The pixels of a PNG, decoded by the `png` crate, as 8-bit RGB or RGBA.
fn decode(png_bytes: &[u8]) -> (png::OutputInfo, Vec<u8>) {
    let mut r = png::Decoder::new(std::io::Cursor::new(png_bytes))
        .read_info()
        .unwrap();
    let mut buf = vec![0; r.output_buffer_size().unwrap()];
    let info = r.next_frame(&mut buf).unwrap();
    buf.truncate(info.buffer_size());
    (info, buf)
}

#[test]
fn stitched_strips_decode_to_the_whole_render() {
    for (w, h, q) in [
        (1, 1, Quality::Turbo),
        (7, 5, Quality::Exact),
        (333, 191, Quality::Fast),
        (390, 844, Quality::Turbo),
        (1920, 1080, Quality::Turbo),
    ] {
        let cmds = with_sparkles(w, h);
        for mode in [EncodeMode::Speed, EncodeMode::Small] {
            for alpha in [false, true] {
                let whole = pigment_render::render_png(&cmds, q, &[], alpha, mode).unwrap();
                let (want_info, want) = decode(&whole);
                for split in all_splits(h, &[1, 3, 6]) {
                    let strips: Vec<Vec<u8>> = split
                        .iter()
                        .map(|&r| render_png_strip(&cmds, q, &[], alpha, mode, r).unwrap())
                        .collect();
                    let refs: Vec<&[u8]> = strips.iter().map(|s| s.as_slice()).collect();
                    let png = stitch_png(&refs).unwrap();
                    let (info, got) = decode(&png);
                    let what = format!("{w}x{h} {q:?} {mode:?} alpha {alpha} {split:?}");
                    assert_eq!(
                        (info.width, info.height, info.color_type),
                        (want_info.width, want_info.height, want_info.color_type),
                        "{what}"
                    );
                    if let Some(d) = near(&got, &want) {
                        panic!("{what}: {d}");
                    }
                    // The same file from the parts, with the strips' blocks between.
                    let infos: Vec<_> = refs.iter().map(|s| strip_info(s).unwrap()).collect();
                    let (head, tail) = stitch_parts(&infos).unwrap();
                    let mut joined = head;
                    for s in &refs {
                        joined.extend_from_slice(&s[40..]);
                    }
                    joined.extend_from_slice(&tail);
                    assert!(joined == png, "{what}: parts differ from stitch_png");
                }
            }
        }
    }
}

#[test]
fn checksum_combines_match_the_joined_data() {
    let data: Vec<u8> = (0..200_000u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
        .collect();
    for cut in [
        0, 1, 15, 16, 17, 5551, 5552, 65_520, 65_521, 65_522, 131_042, 199_999, 200_000,
    ] {
        let (a, b) = data.split_at(cut);
        let len2 = b.len() as u64;
        assert_eq!(
            crc32_combine(crc32(0, a), crc32(0, b), len2),
            crc32(0, &data),
            "crc cut {cut}"
        );
        assert_eq!(
            adler32_combine(adler32(1, a), adler32(1, b), len2),
            adler32(1, &data),
            "adler cut {cut}"
        );
    }
    // Three parts, combined left to right.
    let (a, rest) = data.split_at(70_001);
    let (b, c) = rest.split_at(65_521 + 7);
    let crc = crc32_combine(
        crc32_combine(crc32(0, a), crc32(0, b), b.len() as u64),
        crc32(0, c),
        c.len() as u64,
    );
    assert_eq!(crc, crc32(0, &data));
    let ad = adler32_combine(
        adler32_combine(adler32(1, a), adler32(1, b), b.len() as u64),
        adler32(1, c),
        c.len() as u64,
    );
    assert_eq!(ad, adler32(1, &data));
}

#[test]
fn bad_rows_and_bad_strips_are_errors() {
    let s = scenes::nebula_violet(64, 48);
    let rows_err = Err::<(), _>(Error::Strip(StripError::Rows));
    for rows in [
        (0, 0),
        (5, 5),
        (10, 4),
        (0, 49),
        (48, 49),
        (u32::MAX, u32::MAX),
    ] {
        assert_eq!(
            render_rows(&s.cmds, Quality::Turbo, &[], rows).map(|_| ()),
            rows_err,
            "{rows:?}"
        );
        let r = render_png_strip(&s.cmds, Quality::Fast, &[], false, EncodeMode::Speed, rows);
        assert_eq!(r.map(|_| ()), rows_err, "{rows:?}");
    }
    // Not a command buffer: the decoder's error.
    assert!(matches!(
        render_rows(&[1, 2, 3], Quality::Turbo, &[], (0, 1)),
        Err(Error::Decode(_))
    ));
    assert!(
        render_png_strip(
            &s.cmds[..30],
            Quality::Turbo,
            &[],
            false,
            EncodeMode::Small,
            (0, 1)
        )
        .is_err()
    );

    let strip = |y0, y1, mode, alpha| {
        render_png_strip(&s.cmds, Quality::Turbo, &[], alpha, mode, (y0, y1)).unwrap()
    };
    let (a, b) = (
        strip(0, 20, EncodeMode::Speed, false),
        strip(20, 48, EncodeMode::Speed, false),
    );
    assert!(stitch_png(&[&a, &b]).is_ok());
    assert_eq!(stitch_png(&[]), Err(StripError::Empty));
    // Out of order, a gap, an overlap, not reaching the height.
    assert_eq!(stitch_png(&[&b, &a]), Err(StripError::Mismatch));
    let c = strip(21, 48, EncodeMode::Speed, false);
    assert_eq!(stitch_png(&[&a, &c]), Err(StripError::Mismatch));
    let d = strip(19, 48, EncodeMode::Speed, false);
    assert_eq!(stitch_png(&[&a, &d]), Err(StripError::Mismatch));
    assert_eq!(stitch_png(&[&a]), Err(StripError::Mismatch));
    // Mode or alpha differ.
    assert_eq!(
        stitch_png(&[&a, &strip(20, 48, EncodeMode::Small, false)]),
        Err(StripError::Mismatch)
    );
    assert_eq!(
        stitch_png(&[&a, &strip(20, 48, EncodeMode::Speed, true)]),
        Err(StripError::Mismatch)
    );
    // Another picture's size.
    let other = scenes::nebula_violet(65, 48);
    let e = render_png_strip(
        &other.cmds,
        Quality::Turbo,
        &[],
        false,
        EncodeMode::Speed,
        (20, 48),
    )
    .unwrap();
    assert_eq!(stitch_png(&[&a, &e]), Err(StripError::Mismatch));
    // Cut short, a byte too many, a bad magic, a header cut short.
    assert_eq!(
        stitch_png(&[&a, &b[..b.len() - 1]]),
        Err(StripError::Format)
    );
    let mut long = b.clone();
    long.push(0);
    assert_eq!(stitch_png(&[&a, &long]), Err(StripError::Format));
    let mut magic = b.clone();
    magic[0] ^= 1;
    assert_eq!(stitch_png(&[&a, &magic]), Err(StripError::Format));
    assert_eq!(stitch_png(&[&a, &b[..39]]), Err(StripError::Format));
    // A header whose rows are out of range.
    let mut rows = b.clone();
    rows[16..20].copy_from_slice(&100u32.to_le_bytes());
    assert!(stitch_png(&[&a, &rows]).is_err());
}

#[test]
fn an_empty_scene_in_strips() {
    let cmds = SceneBuilder::new(10, 9).finish();
    for q in QUALITIES {
        check_rows(&cmds, q, &[even(9, 3), even(9, 9)], "empty");
    }
}
