//! pigment-font against the oracles resvg-js 2.6 uses (rustybuzz 0.13 for shaping, ttf-parser
//! 0.20 for outlines), on Seedwall's Latin fonts: every glyph's outline, and the shaping of a
//! corpus of Seedwall's own text and Latin samples (kerning, ligatures, contextual alternates,
//! accents) in every face.
//!
//! The fonts come from Seedwall (SEEDWALL_DIR, default ../Seedwall beside this repo, as the
//! golden test finds it). Without them the test is skipped locally and fails in CI.

use std::path::PathBuf;

use pigment_font::{Face, Outline};

fn fonts() -> Vec<(String, Vec<u8>)> {
    let root = std::env::var("SEEDWALL_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../Seedwall"));
    let dir = root.join("public/fonts");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        assert!(
            std::env::var("CI").is_err(),
            "the font oracle test needs Seedwall's fonts at {}",
            dir.display()
        );
        eprintln!("skipped: no fonts at {}", dir.display());
        return Vec::new();
    };
    let mut out: Vec<(String, Vec<u8>)> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "ttf"))
        .map(|p| {
            (
                p.file_name().unwrap().to_string_lossy().into_owned(),
                std::fs::read(&p).unwrap(),
            )
        })
        .collect();
    out.sort();
    out
}

/// Seedwall's default text in its Latin generators, and samples that exercise each face's
/// kerning, ligatures, contextual alternates and accented letters.
const CORPUS: &[&str] = &[
    "Less, but better.",
    "Find your",
    "elevation.",
    "Lay it on",
    "thick.",
    "Hello, world.",
    "Ship every day.",
    "COMPILE. DEBUG. DEPLOY. REPEAT.",
    "SCALE 1:1 · UNITS MM",
    "WORKSTATION / REV B",
    "LIFTOFFT+00:00:00",
    "while (retries-- > 0) await tick();",
    "// TODO: make it faster",
    "export default defineConfig({ strict: true });",
    "if (cache.has(key)) return cache.get(key);",
    "return items.filter(Boolean).map(toRow);",
    "\"ship it\" -> => != !== === <= >= :: ... /* */ <!-- --> |> <|",
    "15° 30° 45° 60° 75°",
    "Great software is rarely written in one heroic night.",
    "AVATAR WAVE To Ty Yo Vo P. F, LT T. Wa Ye",
    "office affluent fifty flow ffi ffl fj Th",
    "Café naïve résumé façade Ångström Øre Œuvre über",
    "1/2 3/4 10:30 1x1 2x2 #1 $5 100% @home a&b",
    "“Quoted” ‘single’ — en–dash … •",
    "",
    " ",
];

/// rustybuzz's output, in our type.
fn reference(data: &[u8], text: &str) -> Vec<pigment_font::Shaped> {
    let face = rustybuzz::Face::from_slice(data, 0).unwrap();
    let mut b = rustybuzz::UnicodeBuffer::new();
    b.push_str(text);
    b.set_direction(rustybuzz::Direction::LeftToRight);
    let out = rustybuzz::shape(&face, &[], b);
    out.glyph_infos()
        .iter()
        .zip(out.glyph_positions())
        .map(|(i, p)| pigment_font::Shaped {
            glyph: i.glyph_id as u16,
            cluster: i.cluster,
            x_advance: p.x_advance,
            y_advance: p.y_advance,
            x_offset: p.x_offset,
            y_offset: p.y_offset,
        })
        .collect()
}

#[test]
fn shaping_matches_rustybuzz() {
    let mut failures = Vec::new();
    for (name, data) in fonts() {
        if name.contains("Devanagari") {
            continue;
        }
        let face = Face::parse(data.clone()).unwrap();
        for text in CORPUS {
            let got = face.shape(text, true);
            let want = reference(&data, text);
            if got != want {
                let k = got
                    .iter()
                    .zip(&want)
                    .position(|(a, b)| a != b)
                    .unwrap_or(got.len().min(want.len()));
                let w = |v: &[pigment_font::Shaped]| {
                    v[k.saturating_sub(2)..(k + 3).min(v.len())].to_vec()
                };
                failures.push(format!(
                    "{name} {text:?} at {k} (lengths {} {})\n  got  {:?}\n  want {:?}",
                    got.len(),
                    want.len(),
                    w(&got),
                    w(&want)
                ));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[derive(Default, PartialEq, Debug)]
struct Rec(Vec<String>);

impl Outline for Rec {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.push(format!("M{x} {y}"));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.push(format!("L{x} {y}"));
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.0.push(format!("Q{x1} {y1} {x} {y}"));
    }
    fn close(&mut self) {
        self.0.push("Z".into());
    }
}

impl ttf_parser::OutlineBuilder for Rec {
    fn move_to(&mut self, x: f32, y: f32) {
        Outline::move_to(self, x, y)
    }
    fn line_to(&mut self, x: f32, y: f32) {
        Outline::line_to(self, x, y)
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        Outline::quad_to(self, x1, y1, x, y)
    }
    fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {
        self.0.push("C".into());
    }
    fn close(&mut self) {
        Outline::close(self)
    }
}

#[test]
fn outlines_metrics_and_cmap_match_ttf_parser() {
    for (name, data) in fonts() {
        let face = Face::parse(data.clone()).unwrap();
        let tp = ttf_parser::Face::parse(&data, 0).unwrap();
        assert_eq!(face.units_per_em(), tp.units_per_em(), "{name}");
        assert_eq!(face.ascender(), tp.ascender(), "{name}");
        assert_eq!(face.descender(), tp.descender(), "{name}");
        assert_eq!(face.num_glyphs(), tp.number_of_glyphs(), "{name}");
        assert_eq!(face.weight(), tp.weight().to_number(), "{name}");
        assert_eq!(
            face.style() == pigment_font::Style::Italic,
            tp.is_italic(),
            "{name}"
        );
        for g in 0..face.num_glyphs() {
            let (mut a, mut b) = (Rec::default(), Rec::default());
            let ours = face.outline(g, &mut a);
            let theirs = tp.outline_glyph(ttf_parser::GlyphId(g), &mut b).is_some();
            assert_eq!((ours, &a), (theirs, &b), "{name} glyph {g}");
            assert_eq!(
                Some(face.advance(g)),
                tp.glyph_hor_advance(ttf_parser::GlyphId(g)),
                "{name} glyph {g}"
            );
        }
        for c in (0..0x3000u32)
            .chain(0x1F300..0x1F400)
            .filter_map(char::from_u32)
        {
            assert_eq!(
                face.glyph_index(c),
                tp.glyph_index(c).map(|g| g.0),
                "{name} {c:?}"
            );
        }
    }
}

#[test]
fn family_names_as_fontdb_reads_them() {
    let fonts = fonts();
    if fonts.is_empty() {
        return;
    }
    let fam = |n: &str| {
        let (_, d) = fonts.iter().find(|f| f.0 == n).unwrap();
        Face::parse(d.clone()).unwrap().families()[0].clone()
    };
    assert_eq!(fam("Inter-Regular.ttf"), "Inter");
    assert_eq!(fam("JetBrainsMono-Italic.ttf"), "JetBrains Mono");
    assert_eq!(fam("InstrumentSerif-Regular.ttf"), "Instrument Serif");
    assert_eq!(fam("SchibstedGrotesk-Regular.ttf"), "Schibsted Grotesk");
    assert_eq!(fam("Lora-Italic.ttf"), "Lora");
}

/// Random strings over Latin letters, digits, punctuation and the operators JetBrains Mono's
/// contextual alternates join, in every face, against rustybuzz.
#[test]
fn random_text_matches_rustybuzz() {
    const ALPHABETS: [&str; 2] = [
        "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789      .,;:!?'\"-–—()[]{}<>=+*/\\|&%$#@_~^`°·…éèàüöñçßÆœ“”‘’",
        "<>=!-|/*:.&+~#?_^%$@[]{}() 0x1Fiwl",
    ];
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut rand = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let mut failures = Vec::new();
    for (name, data) in fonts() {
        if name.contains("Devanagari") {
            continue;
        }
        let face = Face::parse(data.clone()).unwrap();
        for k in 0..4000 {
            let chars: Vec<char> = ALPHABETS[k % 2].chars().collect();
            let len = 1 + rand(24);
            let text: String = (0..len).map(|_| chars[rand(chars.len())]).collect();
            if face.shape(&text, true) != reference(&data, &text) {
                failures.push(format!("{name} {text:?}"));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} mismatches, first: {:?}",
        failures.len(),
        &failures[..failures.len().min(12)]
    );
}
