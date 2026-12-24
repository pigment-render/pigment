//! Malformed fonts never panic: garbage, every truncation of a real font's tables and bytes
//! flipped at random are refused or read as far as they go, and shaping and outlines on what
//! parses stay within bounds.
//!
//! The real fonts come from Seedwall (SEEDWALL_DIR, default ../Seedwall beside this repo); without
//! them only the garbage cases run.

use std::path::PathBuf;

use pigment_font::{Face, FontError, Outline};

struct Count(usize);

impl Outline for Count {
    fn move_to(&mut self, _: f32, _: f32) {
        self.0 += 1;
    }
    fn line_to(&mut self, _: f32, _: f32) {
        self.0 += 1;
    }
    fn quad_to(&mut self, _: f32, _: f32, _: f32, _: f32) {
        self.0 += 1;
    }
    fn close(&mut self) {
        self.0 += 1;
    }
}

/// Everything a face offers, on text that exercises shaping.
fn exercise(face: &Face) {
    for t in ["Wave To, office -> != ===", "1/2 fi fl ffi", "é ü ñ", ""] {
        for kerning in [true, false] {
            let s = face.shape(t, kerning);
            assert!(s.len() <= 64 + 8 * t.len());
            for g in s.iter().take(32) {
                face.outline(g.glyph, &mut Count(0));
            }
        }
    }
    for g in [
        0,
        1,
        2,
        face.num_glyphs().saturating_sub(1),
        face.num_glyphs(),
        u16::MAX,
    ] {
        face.outline(g, &mut Count(0));
        face.advance(g);
    }
    for c in ['A', 'z', '0', '€', '\u{10FFFF}'] {
        face.glyph_index(c);
    }
}

fn seedwall_font(name: &str) -> Option<Vec<u8>> {
    let root = std::env::var("SEEDWALL_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../Seedwall"));
    std::fs::read(root.join("public/fonts").join(name)).ok()
}

#[test]
fn garbage_is_refused() {
    assert!(matches!(Face::parse(Vec::new()), Err(FontError::NotAFont)));
    assert!(matches!(
        Face::parse(b"OTTO\0\0\0\0".to_vec()),
        Err(FontError::Cff)
    ));
    assert!(matches!(
        Face::parse(b"ttcf\0\0\0\0".to_vec()),
        Err(FontError::Collection)
    ));
    assert!(Face::parse(vec![0, 1, 0, 0]).is_err());
    assert!(Face::parse(vec![0xFF; 4096]).is_err());
    // A header that names tables past the end.
    let mut d = vec![0u8, 1, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0];
    for t in [b"head", b"maxp", b"cmap"] {
        d.extend_from_slice(t);
        d.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0xFF, 0, 0, 0, 0xFF, 0]);
    }
    if let Ok(face) = Face::parse(d) {
        exercise(&face);
    }
}

#[test]
fn truncated_and_corrupted_fonts_never_panic() {
    for name in ["Inter-Regular.ttf", "JetBrainsMono-Italic.ttf"] {
        let Some(data) = seedwall_font(name) else {
            assert!(
                std::env::var("CI").is_err(),
                "needs Seedwall's fonts (SEEDWALL_DIR)"
            );
            eprintln!("skipped: no Seedwall fonts");
            return;
        };
        // Truncations at every 1/64 of the file and at each table's start.
        let mut cuts: Vec<usize> = (0..64).map(|k| data.len() * k / 64).collect();
        let n = u16::from_be_bytes([data[4], data[5]]) as usize;
        for i in 0..n {
            let r = 12 + 16 * i + 8;
            cuts.push(u32::from_be_bytes(data[r..r + 4].try_into().unwrap()) as usize);
        }
        for cut in cuts {
            if let Ok(face) = Face::parse(data[..cut.min(data.len())].to_vec()) {
                exercise(&face);
            }
        }
        // Bytes flipped at random (xorshift, fixed seed).
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        for _ in 0..200 {
            let mut d = data.clone();
            for _ in 0..64 {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let i = (x % d.len() as u64) as usize;
                d[i] ^= (x >> 32) as u8 | 1;
            }
            if let Ok(face) = Face::parse(d) {
                exercise(&face);
            }
        }
    }
}
