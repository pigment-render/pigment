use super::jsmath::{self, cos_v8, hypot, pow_v8, round, sin_v8};
use super::*;

/// FNV-1a over the little-endian bytes of each result: the hash `nebula.test.ts` computes from
/// Node's own Math over the same inputs.
fn fnv(results: impl Iterator<Item = f64>) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for v in results {
        for b in v.to_le_bytes() {
            h ^= b as u32;
            h = h.wrapping_mul(0x0100_0193);
        }
    }
    h
}

/// The inputs of the maths check (the same in nebula.test.ts): every blob rotation angle, then
/// 100 000 angles in [-1, 4) and 100 000 stars' `rng() ** 14`, from mulberry32 seed 2023;
/// the 256 channels of `luminance`; 50 000 hypot pairs.
fn math_results<const F: bool>() -> [u32; 4] {
    let mut rng = Rng::new(2023.0);
    let mut angles: Vec<f64> = (0..=18000)
        .map(|k| ((k as f64 / 100.0) * std::f64::consts::PI) / 180.0)
        .collect();
    angles.extend((0..100_000).map(|_| -1.0 + rng.next() * 5.0));
    let sins = fnv(angles.iter().map(|&x| sin_v8::<F>(x)));
    let coss = fnv(angles.iter().map(|&x| cos_v8::<F>(x)));
    let mut pows: Vec<f64> = (0..100_000)
        .map(|_| pow_v8::<F>(rng.next(), 14.0))
        .collect();
    pows.extend((0..256).map(|c| pow_v8::<F>((c as f64 / 255.0 + 0.055) / 1.055, 2.4)));
    let hyp =
        fnv((0..50_000).map(|_| hypot((rng.next() - 0.5) * 4000.0, (rng.next() - 0.5) * 3000.0)));
    [sins, coss, fnv(pows.into_iter()), hyp]
}

/// Node 22 (V8 12.4) on arm64 (Apple M4): its Math over `math_results`' inputs.
const V8_ARM64: [u32; 4] = [0x2f22_64cf, 0x0c62_b4d2, 0xf603_036a, 0x8309_f75f];
/// The same functions without fused multiply-adds: x86-64 V8's results, by construction.
const V8_X86_64: [u32; 4] = [0x04c4_3434, 0xf931_98df, 0xfb66_3b3a, 0x8309_f75f];

#[test]
fn maths_match_v8() {
    assert_eq!(math_results::<true>(), V8_ARM64, "arm64 (fused) results");
    assert_eq!(math_results::<false>(), V8_X86_64, "x86-64 results");
}

#[test]
fn special_values_follow_ecmascript() {
    let pow = jsmath::pow;
    assert!(pow(1.0, f64::INFINITY).is_nan());
    assert!(pow(-1.0, f64::NEG_INFINITY).is_nan());
    assert!(pow(2.0, f64::NAN).is_nan());
    assert_eq!(pow(f64::NAN, 0.0), 1.0);
    assert_eq!(pow(0.0, 14.0), 0.0);
    assert_eq!(pow(-0.0, 3.0).to_bits(), (-0.0f64).to_bits());
    assert_eq!(pow(0.0, -1.0), f64::INFINITY);
    assert_eq!(pow(-2.0, 3.0), -8.0);
    assert!(pow(-2.0, 0.5).is_nan());
    assert_eq!(pow(2.0, 1024.0), f64::INFINITY);
    assert_eq!(pow(2.0, -1074.0), 5e-324);
    assert_eq!(pow(10.0, 2.0), 100.0);
    assert_eq!(round(-0.5).to_bits(), (-0.0f64).to_bits());
    assert_eq!(round(2.5), 3.0);
    assert_eq!(round(-2.5), -2.0);
    assert_eq!(round(0.49999999999999994), 0.0);
    assert_eq!(hypot(3.0, 4.0), 5.0);
    assert_eq!(hypot(f64::NAN, f64::INFINITY), f64::INFINITY);
    assert_eq!(jsmath::sin(0.0), 0.0);
    assert_eq!(jsmath::cos(0.0), 1.0);
    assert!(jsmath::sin(1e300).is_nan(), "past the generator's range");
}

/// The params' text form; `n:` values are given as decimals here and written as their bits.
fn wire(kv: &[(&str, &str)]) -> String {
    kv.iter()
        .map(|(k, v)| match v.strip_prefix("n:") {
            Some(num) => format!("{k}\0n:{:016x}", num.parse::<f64>().unwrap().to_bits()),
            None => format!("{k}\0{v}"),
        })
        .collect::<Vec<_>>()
        .join("\0")
}

#[test]
fn params_resolve_and_check() {
    let mut p = Params::preset("milky-way").unwrap();
    assert_eq!(p.get("shape"), Some(&Value::Str("band".into())));
    assert_eq!(p.get("stars"), Some(&Value::Num(2.2)));
    assert_eq!(p.get("bg"), Some(&Value::Str("#04050b".into())));
    assert_eq!(p.get("text.font"), Some(&Value::Str("display".into())));
    p.apply(&wire(&[
        ("seed", "n:42"),
        ("text.line1", "s:a\\\\b\\0c"),
        ("dust", "b:false"),
    ]))
    .unwrap();
    assert_eq!(p.get("seed"), Some(&Value::Num(42.0)));
    assert_eq!(p.get("text.line1"), Some(&Value::Str("a\\b\0c".into())));
    assert_eq!(p.get("dust"), Some(&Value::Bool(false)));
    assert_eq!(
        Params::preset("oled-quote").unwrap().get("text.none"),
        Some(&Value::Bool(false))
    );
    assert_eq!(Params::preset("violet").unwrap(), Params::default());
    assert_eq!(p.get("nope"), None);
    let bad = |kv: &[(&str, &str)]| Params::default().apply(&wire(kv)).unwrap_err();
    assert!(bad(&[("clouds", "n:1.5")]).contains("finite number, 0 to 1"));
    assert!(bad(&[("clouds", "n:NaN")]).contains("finite number"));
    assert!(bad(&[("scale", "n:inf")]).contains("finite number, 0.5 to 2.5"));
    assert!(bad(&[("seed", "n:-inf")]).ends_with("finite number"));
    assert!(bad(&[("seed", "x:1")]).contains("wrong kind"));
    assert!(bad(&[("stars", "s:1")]).contains("wrong kind"));
    assert!(bad(&[("dust", "n:1")]).contains("wrong kind"));
    assert!(bad(&[("bg", "s:red")]).contains("#rgb"));
    assert!(bad(&[("bg", "s:#12345")]).contains("#rgb"));
    assert!(bad(&[("shape", "s:spiral")]).contains("one of cloud, band, drift"));
    assert!(bad(&[("text.font", "s:comic")]).contains("one of"));
    assert!(bad(&[("nope", "n:1")]).contains("not a nebula param"));
    assert!(bad(&[("dust", "b:yes")]).contains("malformed"));
    assert!(bad(&[("text.line1", &format!("s:{}", "x".repeat(81)))]).contains("too long"));
    assert!(bad(&[("text.line1", "s:a\\q")]).contains("escape"));
    assert!(
        Params::default()
            .apply("seed")
            .unwrap_err()
            .contains("pairs")
    );
    assert!(
        Params::default()
            .apply("seed\0n:12")
            .unwrap_err()
            .contains("malformed number")
    );
    assert!(
        Params::default()
            .apply("seed\0n:zzzzzzzzzzzzzzzz")
            .unwrap_err()
            .contains("malformed number")
    );
    assert!(
        Params::default()
            .apply("seed\0d:1e5")
            .unwrap_err()
            .contains("malformed number")
    );
    assert!(
        Params::default()
            .apply("seed\0d:1234567890123456")
            .unwrap_err()
            .contains("malformed number")
    );
    assert!(
        Params::preset("nope")
            .unwrap_err()
            .contains("must be violet")
    );
    // 80 UTF-16 units: 40 astral characters fit, 41 do not.
    let mut p = Params::default();
    p.apply(&wire(&[("text.line2", &format!("s:{}", "😀".repeat(40)))]))
        .unwrap();
    assert!(
        p.apply(&wire(&[("text.line2", &format!("s:{}", "😀".repeat(41)))]))
            .is_err()
    );
    p.apply("").unwrap();
    // Short decimals read as JavaScript reads them.
    for d in ["0.7", "0.04", "1.3", "2.2", "-0.25", "123.456", "0.1", "16"] {
        assert_eq!(decimal(d), Some(d.parse::<f64>().unwrap()), "{d}");
    }
}

#[test]
fn colours_mix_and_lift_as_seedwall() {
    assert_eq!(mix_hex("#06040f", "#6a2bd9", 0.12), "#120927");
    assert_eq!(mix_hex("#fff", "#000", 0.5), "#808080");
    assert_eq!(lift_for_black("#f4ecff", 4.5), "#f4ecff");
    let lifted = lift_for_black("#101040", 4.5);
    assert!(contrast_on_black(&lifted) >= 4.5, "{lifted}");
}

fn scene(preset: &str, w: u32, h: u32) -> Scene {
    build(&Params::preset(preset).unwrap(), Frame::full(w, h)).unwrap()
}

#[test]
fn builds_every_preset_at_every_size_and_renders() {
    for preset in PRESETS {
        for (w, h) in [(1, 1), (3, 7), (64, 36), (39, 85), (60, 1), (1, 60)] {
            let s = scene(preset, w, h);
            assert_eq!(&s.cmds[..4], b"PGM1");
            assert_eq!(s.externals.len(), (preset == "oled-quote") as usize);
            let ext: Vec<_> = s
                .externals
                .iter()
                .map(|e| {
                    (
                        vec![0u8; (e.bounds[2] * e.bounds[3] * 4) as usize],
                        e.bounds,
                    )
                })
                .collect();
            let ext: Vec<_> = ext
                .iter()
                .map(|(px, b)| crate::External {
                    rgba: px,
                    bounds: (b[0], b[1], b[2], b[3]),
                })
                .collect();
            let img = crate::render(&s.cmds, crate::Quality::Turbo, &ext).unwrap();
            assert_eq!(img.rgba.len(), (w * h * 4) as usize, "{preset} {w}x{h}");
            // The same input builds the same bytes.
            assert_eq!(scene(preset, w, h), s);
        }
    }
}

#[test]
fn degenerate_scenes_build() {
    let mut p = Params::default();
    p.apply(&wire(&[
        ("clouds", "n:0"),
        ("stars", "n:0"),
        ("grain", "n:0"),
        ("core", "b:false"),
        ("dust", "b:false"),
    ]))
    .unwrap();
    let s = build(&p, Frame::full(5, 5)).unwrap();
    assert!(
        s.cmds.len() < 200,
        "background and sky only: {} bytes",
        s.cmds.len()
    );
    p.apply(&wire(&[("background.trueBlack", "b:true")]))
        .unwrap();
    // Space only: the header, one rect and End.
    assert_eq!(
        build(&p, Frame::full(5, 5)).unwrap().cmds.len(),
        20 + 44 + 1
    );
}

#[test]
fn bad_frames_are_errors() {
    let p = Params::default();
    for f in [
        Frame::full(0, 10),
        Frame::full(10, 0),
        Frame::full(10, 8193),
        Frame {
            out_w: 0,
            ..Frame::full(10, 10)
        },
        Frame {
            view_x: f64::NAN,
            ..Frame::full(10, 10)
        },
        Frame {
            view_y: f64::INFINITY,
            ..Frame::full(10, 10)
        },
    ] {
        assert!(build(&p, f).is_err(), "{f:?}");
    }
}

#[test]
fn text_and_safe_areas_make_zones_and_markup() {
    let mut p = Params::preset("oled-quote").unwrap();
    p.apply(&wire(&[
        (
            "text.paragraph",
            "s:A paragraph under the quote, long enough to wrap onto lines.",
        ),
        ("text.safeArea", "s:clock-bottom"),
    ]))
    .unwrap();
    let s = build(&p, Frame::full(1179, 2556)).unwrap();
    let svg = &s.externals[0].svg_markup;
    assert!(
        svg.starts_with(
            "<g class=\"ws-text\"><g font-family=\"'Instrument Serif', Georgia, serif\""
        ),
        "{svg}"
    );
    assert!(
        svg.contains("<tspan font-style=\"italic\">further</tspan>"),
        "{svg}"
    );
    assert!(svg.contains("fill-opacity=\"0.78\""), "{svg}");
    assert_eq!(s.externals[0].bounds, [0, 0, 1179, 2556]);
    // A crop moves and clamps the external's bounds.
    let c = build(
        &p,
        Frame {
            out_w: 100,
            out_h: 50,
            view_x: 1100.5,
            view_y: -10.0,
            ..Frame::full(1179, 2556)
        },
    )
    .unwrap();
    assert_eq!(c.externals[0].bounds, [0, 10, 79, 40]);
}

#[test]
fn seeds_wrap_as_uint32() {
    let a = |seed: f64| {
        let mut p = Params::default();
        p.apply(&format!("seed\0n:{:016x}", seed.to_bits()))
            .unwrap();
        build(&p, Frame::full(40, 30)).unwrap().cmds
    };
    assert_eq!(a(7.9), a(7.0));
    assert_eq!(a(-1.0), a(4_294_967_295.0));
    assert_eq!(a(4_294_967_296.0 + 7.0), a(7.0));
    assert_ne!(a(8.0), a(7.0));
}

/// The largest side `n` (scene `n` x 1, or 1 x `n` when `portrait`) that `p` builds at, found by
/// bisection (the cost grows with the long side), with the error past it.
fn cost_edge(p: &Params, portrait: bool) -> (u32, String) {
    let frame = |n: u32| {
        if portrait {
            Frame::full(1, n)
        } else {
            Frame::full(n, 1)
        }
    };
    let (mut lo, mut hi) = (1u32, 8192u32);
    assert!(build(p, frame(lo)).is_ok());
    let err = build(p, frame(hi)).expect_err("8192 x 1 is over the limit");
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        if build(p, frame(mid)).is_ok() {
            lo = mid
        } else {
            hi = mid
        }
    }
    let past = build(p, frame(lo + 1)).expect_err("one more pixel is over");
    assert!(
        err.contains("over the limit") && past.contains("over the limit"),
        "{past}"
    );
    (lo, past)
}

#[test]
fn extreme_aspect_ratios_are_refused_not_run_out_of_memory() {
    let mut p = Params::default();
    p.apply(&wire(&[("stars", "n:3")])).unwrap();
    for f in [Frame::full(8192, 1), Frame::full(1, 8192)] {
        let e = build(&p, f).unwrap_err();
        assert!(
            e.contains("gas blobs and") && e.contains("over the limit"),
            "{e}"
        );
    }
    // At 1x stars an n x 1 strip has 1000 n stars and dust (and a few blobs): the edge is near 200.
    p.apply(&wire(&[("stars", "n:1")])).unwrap();
    let (n, _) = cost_edge(&p, false);
    assert!((150..200).contains(&n), "{n}");
    let (n, _) = cost_edge(&p, true);
    assert!((150..200).contains(&n), "{n}");
    // No stars: the gas blobs alone reach it (5 each).
    p.apply(&wire(&[("stars", "n:0"), ("scale", "n:0.5")]))
        .unwrap();
    let (n, past) = cost_edge(&p, false);
    assert!(n > 200 && past.contains(" and 0 stars"), "{n} {past}");
    // A square scene at the most stars is far from it.
    p.apply(&wire(&[("stars", "n:3")])).unwrap();
    assert!(build(&p, Frame::full(8192, 8192)).is_ok());
}
