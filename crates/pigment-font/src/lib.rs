//! pigment-font: Pigment's own font reader and shaper, for SVG text (std and alloc only).
//!
//! It reads TrueType-flavoured OpenType fonts (`glyf` outlines; CFF and collections are refused):
//! the character map (formats 4 and 12), horizontal metrics, glyph outlines with composite
//! glyphs, the family name, weight, style and stretch that CSS font matching needs, and the
//! OpenType layout tables. [`Face::shape`] turns text into positioned glyphs the way HarfBuzz's
//! default shaper does for left-to-right text (GSUB substitutions and GPOS positioning for the
//! features it turns on by default); `tests/oracle.rs` holds it to rustybuzz on Seedwall's fonts.
//!
//! Every read is bounds-checked: a malformed font draws wrongly or not at all, never panics.

#![deny(unsafe_code)]

mod data;
mod glyf;
mod shape;

use data::{i16_, sub, tag, u16_, u32_};

pub use glyf::Outline;
pub use shape::Shaped;

/// A face's style, as CSS font matching sees it (from `OS/2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Style {
    Normal,
    Italic,
    Oblique,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FontError {
    /// Not an OpenType or TrueType font.
    NotAFont,
    /// A font with CFF (PostScript) outlines: only `glyf` outlines are read.
    Cff,
    /// A font collection (`ttcf`): pass one font.
    Collection,
    /// A required table is missing or does not fit in the file.
    Table(&'static str),
}

impl std::fmt::Display for FontError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FontError::NotAFont => f.write_str("not an OpenType or TrueType font"),
            FontError::Cff => f.write_str("CFF outlines are not supported (only glyf)"),
            FontError::Collection => f.write_str("font collections are not supported"),
            FontError::Table(t) => write!(f, "the {t} table is missing or malformed"),
        }
    }
}

impl std::error::Error for FontError {}

/// A byte range of the font data.
#[derive(Debug, Clone, Copy, Default)]
struct Range(usize, usize);

/// One font face. It owns its bytes; parsing reads only the headers.
#[derive(Debug, Clone)]
pub struct Face {
    data: Vec<u8>,
    families: Vec<String>,
    style: Style,
    weight: u16,
    stretch: u16,
    units_per_em: u16,
    ascender: i16,
    descender: i16,
    num_glyphs: u16,
    num_hmetrics: u16,
    loca_long: bool,
    hmtx: Range,
    loca: Range,
    glyf: Range,
    /// Unicode `cmap` subtables of format 4 or 12, in table order.
    cmaps: Vec<usize>,
    gdef: Range,
    gsub: Range,
    gpos: Range,
    /// Per GSUB and GPOS lookup, the glyphs a match can start at (made on first use).
    starts: [std::sync::OnceLock<Vec<Vec<u64>>>; 2],
}

impl Face {
    /// Reads a font's headers. The bytes are kept for outlines and shaping.
    pub fn parse(data: Vec<u8>) -> Result<Face, FontError> {
        let d = &data[..];
        match &tag(d, 0) {
            [0, 1, 0, 0] | b"true" => {}
            b"OTTO" => return Err(FontError::Cff),
            b"ttcf" => return Err(FontError::Collection),
            _ => return Err(FontError::NotAFont),
        }
        let n = u16_(d, 4) as usize;
        let find = |name: &[u8; 4]| -> Option<Range> {
            (0..n)
                .map(|i| 12 + 16 * i)
                .find(|&r| &tag(d, r) == name)
                .and_then(|r| {
                    let (o, l) = (u32_(d, r + 8) as usize, u32_(d, r + 12) as usize);
                    (o.checked_add(l)? <= d.len()).then_some(Range(o, l))
                })
        };
        let req = |name: &'static str| {
            find(name.as_bytes().try_into().unwrap()).ok_or(FontError::Table(name))
        };
        let head = req("head")?;
        let hhea = req("hhea")?;
        let maxp = req("maxp")?;
        let hmtx = req("hmtx")?;
        let cmap = req("cmap")?;
        let loca = req("loca")?;
        let glyf = req("glyf")?;
        let t = |r: Range| &d[r.0..r.0 + r.1];

        let units_per_em = u16_(t(head), 18);
        if !(16..=16384).contains(&units_per_em) {
            return Err(FontError::Table("head"));
        }
        let loca_long = i16_(t(head), 50) != 0;
        let mut ascender = i16_(t(hhea), 4);
        let mut descender = i16_(t(hhea), 6);
        let num_hmetrics = u16_(t(hhea), 34);
        let num_glyphs = u16_(t(maxp), 4);
        if num_hmetrics == 0 || hmtx.1 < 4 * num_hmetrics as usize {
            return Err(FontError::Table("hmtx"));
        }

        let (mut weight, mut stretch, mut style) = (400, 5, Style::Normal);
        if let Some(os2) = find(b"OS/2").filter(|r| r.1 >= 78) {
            let o = t(os2);
            weight = u16_(o, 4);
            stretch = u16_(o, 6).clamp(1, 9);
            let sel = u16_(o, 62);
            if sel & 1 != 0 {
                style = Style::Italic;
            } else if sel & (1 << 9) != 0 && u16_(o, 0) >= 4 {
                style = Style::Oblique;
            }
            // USE_TYPO_METRICS.
            if sel & (1 << 7) != 0 {
                ascender = i16_(o, 68);
                descender = i16_(o, 70);
            }
        }

        let families = find(b"name").map(|r| names(t(r))).unwrap_or_default();

        let c = t(cmap);
        let mut cmaps = Vec::new();
        for i in 0..u16_(c, 2) as usize {
            let r = 4 + 8 * i;
            let (platform, encoding) = (u16_(c, r), u16_(c, r + 2));
            let unicode = platform == 0 || (platform == 3 && (encoding == 1 || encoding == 10));
            let o = u32_(c, r + 4) as usize;
            if unicode && matches!(u16_(c, o), 4 | 12) {
                cmaps.push(cmap.0.saturating_add(o));
            }
        }

        Ok(Face {
            families,
            style,
            weight,
            stretch,
            units_per_em,
            ascender,
            descender,
            num_glyphs,
            num_hmetrics,
            loca_long,
            hmtx,
            loca,
            glyf,
            cmaps,
            gdef: find(b"GDEF").unwrap_or_default(),
            gsub: find(b"GSUB").unwrap_or_default(),
            gpos: find(b"GPOS").unwrap_or_default(),
            starts: Default::default(),
            data,
        })
    }

    /// The family names (the typographic family, else the family; US English first).
    pub fn families(&self) -> &[String] {
        &self.families
    }

    pub fn style(&self) -> Style {
        self.style
    }

    /// `usWeightClass` (400 without an `OS/2` table).
    pub fn weight(&self) -> u16 {
        self.weight
    }

    /// `usWidthClass`, 1 (ultra-condensed) to 9 (ultra-expanded); 5 is normal.
    pub fn stretch(&self) -> u16 {
        self.stretch
    }

    pub fn units_per_em(&self) -> u16 {
        self.units_per_em
    }

    /// The ascender and descender in font units (`OS/2` typographic metrics when the font asks
    /// for them, else `hhea`).
    pub fn ascender(&self) -> i16 {
        self.ascender
    }

    pub fn descender(&self) -> i16 {
        self.descender
    }

    pub fn num_glyphs(&self) -> u16 {
        self.num_glyphs
    }

    fn table(&self, r: Range) -> &[u8] {
        &self.data[r.0..r.0 + r.1]
    }

    /// The glyph for a character, if the font has one (the first Unicode subtable that maps it).
    pub fn glyph_index(&self, c: char) -> Option<u16> {
        let c = c as u32;
        for &o in &self.cmaps {
            let t = sub(&self.data, o);
            let g = if u16_(t, 0) == 4 {
                cmap4(t, c)
            } else {
                cmap12(t, c)
            };
            if g.is_some() {
                return g;
            }
        }
        None
    }

    /// The horizontal advance of a glyph, in font units.
    pub fn advance(&self, g: u16) -> u16 {
        let h = self.table(self.hmtx);
        let i = g.min(self.num_hmetrics - 1) as usize;
        u16_(h, 4 * i)
    }
}

fn cmap4(t: &[u8], c: u32) -> Option<u16> {
    let c = u16::try_from(c).ok()?;
    let segs = (u16_(t, 6) / 2) as usize;
    let (ends, starts, deltas, ranges) = (14, 16 + 2 * segs, 16 + 4 * segs, 16 + 6 * segs);
    let (mut lo, mut hi) = (0, segs);
    while lo < hi {
        let m = (lo + hi) / 2;
        if u16_(t, ends + 2 * m) < c {
            lo = m + 1;
            continue;
        }
        let start = u16_(t, starts + 2 * m);
        if start > c {
            hi = m;
            continue;
        }
        let delta = u16_(t, deltas + 2 * m);
        let range = u16_(t, ranges + 2 * m);
        return match range {
            0 => Some(c.wrapping_add(delta)),
            0xFFFF => None,
            _ => {
                let at = ranges + 2 * m + range as usize + 2 * (c - start) as usize;
                match u16_(t, at) {
                    0 => None,
                    v => Some(v.wrapping_add(delta)),
                }
            }
        };
    }
    None
}

fn cmap12(t: &[u8], c: u32) -> Option<u16> {
    let (mut lo, mut hi) = (0, u32_(t, 12) as usize);
    while lo < hi {
        let m = (lo + hi) / 2;
        let r = 16usize.saturating_add(12 * m);
        if c < u32_(t, r) {
            hi = m;
        } else if c > u32_(t, r + 4) {
            lo = m + 1;
        } else {
            return u16::try_from(u32_(t, r + 8).checked_add(c - u32_(t, r))?).ok();
        }
    }
    None
}

/// The family names as fontdb collects them: name ID 16 in Unicode encodings, else ID 1; US
/// English first; a Mac Roman English name when no US English Unicode one.
fn names(t: &[u8]) -> Vec<String> {
    let count = u16_(t, 2) as usize;
    let strings = u16_(t, 4) as usize;
    let collect = |id: u16| {
        let mut out: Vec<(String, bool)> = Vec::new();
        for i in 0..count {
            let r = 6 + 12 * i;
            let (platform, encoding, lang) = (u16_(t, r), u16_(t, r + 2), u16_(t, r + 4));
            let unicode = platform == 0 || (platform == 3 && matches!(encoding, 0 | 1 | 10));
            if u16_(t, r + 6) != id || !unicode {
                continue;
            }
            let (len, at) = (u16_(t, r + 8) as usize, strings + u16_(t, r + 10) as usize);
            let units: Vec<u16> = (0..len / 2).map(|k| u16_(t, at + 2 * k)).collect();
            if let Ok(s) = String::from_utf16(&units) {
                out.push((s, platform == 3 && lang == 0x0409));
            }
        }
        if !out.iter().any(|f| f.1) {
            for i in 0..count {
                let r = 6 + 12 * i;
                // Macintosh, Roman, English.
                if u16_(t, r + 6) == id
                    && u16_(t, r) == 1
                    && u16_(t, r + 2) == 0
                    && u16_(t, r + 4) == 0
                {
                    let (len, at) = (u16_(t, r + 8) as usize, strings + u16_(t, r + 10) as usize);
                    let bytes = t.get(at..at + len).unwrap_or(&[]);
                    if bytes.is_ascii() {
                        out.push((String::from_utf8_lossy(bytes).into_owned(), false));
                        break;
                    }
                }
            }
        }
        out
    };
    let mut f = collect(16);
    if f.is_empty() {
        f = collect(1);
    }
    if let Some(i) = f.iter().position(|x| x.1) {
        f.swap(0, i);
    }
    f.into_iter().map(|x| x.0).collect()
}
