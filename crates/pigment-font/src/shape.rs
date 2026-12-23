//! Shaping: characters to positioned glyphs with the OpenType layout tables, as HarfBuzz's
//! default shaper does for left-to-right horizontal text.
//!
//! The steps are HarfBuzz's: map characters through `cmap` (a combining mark joins the cluster
//! of the character before it), apply the GSUB lookups of the default features in lookup order,
//! take advances from `hmtx`, apply the GPOS lookups, zero the advances of marks (GDEF), and
//! resolve mark attachments. What it leaves out, because Latin text in a static TrueType font
//! does not need it: Unicode normalization (the font's own composed glyphs are used), the
//! fraction and random-alternate features, cursive attachment, the legacy `kern` table,
//! vertical text and the complex-script shapers (Devanagari comes in a later milestone).
//!
//! The glyph buffer is edited in place; context lookups track their matched positions across
//! nested substitutions as HarfBuzz's `apply_lookup` does.

use crate::Face;
use crate::data::{class, coverage, i16_, off16, off32, sub, tag, u16_};

/// A positioned glyph, in font units. `cluster` is the byte offset in the text of the first
/// character it came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shaped {
    pub glyph: u16,
    pub cluster: u32,
    pub x_advance: i32,
    pub y_advance: i32,
    pub x_offset: i32,
    pub y_offset: i32,
}

/// GDEF glyph classes.
const BASE: u8 = 1;
const LIGATURE: u8 = 2;
const MARK: u8 = 3;

/// The features HarfBuzz turns on for horizontal left-to-right text with the default shaper,
/// after `rvrn` (its own stage). Fractions and random alternates are left out (see the module).
const FEATURES: [&[u8; 4]; 20] = [
    b"ltra", b"ltrm", b"Harf", b"HARF", b"Buzz", b"BUZZ", b"abvm", b"blwm", b"ccmp", b"locl",
    b"mark", b"mkmk", b"rlig", b"calt", b"clig", b"curs", b"dist", b"kern", b"liga", b"rclt",
];

/// Lookups nest at most this deep.
const MAX_NESTING: u8 = 8;

#[derive(Debug, Clone, Copy)]
struct Info {
    glyph: u16,
    cluster: u32,
    class: u8,
    /// The mark attachment class.
    attach_class: u8,
}

#[derive(Debug, Clone, Copy, Default)]
struct Pos {
    xa: i32,
    ya: i32,
    xo: i32,
    yo: i32,
    /// The index of the glyph this mark attaches to, plus one (0: none).
    base: usize,
}

struct Gdef<'a> {
    classes: &'a [u8],
    attach: &'a [u8],
    sets: &'a [u8],
}

impl Gdef<'_> {
    fn info(&self, glyph: u16, cluster: u32) -> Info {
        Info {
            glyph,
            cluster,
            class: class(self.classes, glyph) as u8,
            attach_class: class(self.attach, glyph) as u8,
        }
    }

    fn in_set(&self, set: u16, g: u16) -> bool {
        set < u16_(self.sets, 2) && coverage(off32(self.sets, 4 + 4 * set as usize), g).is_some()
    }
}

/// One lookup: its type (extensions resolved per subtable), flags and subtables.
#[derive(Clone, Copy)]
struct Lookup<'a> {
    t: &'a [u8],
    kind: u16,
    flag: u16,
    set: u16,
}

struct Shaper<'a> {
    gdef: Gdef<'a>,
    /// The LookupList of the table being applied.
    lookups: &'a [u8],
    gpos: bool,
    /// Per lookup, a bit per glyph a match can start at (see [`starts`]).
    starts: &'a [Vec<u64>],
    buf: Vec<Info>,
    pos: Vec<Pos>,
    /// Nested lookup applications left (HarfBuzz's `max_ops`): bounds the work a font's context
    /// lookups can cause. The plain pass over the buffer is bounded by the buffer's length.
    ops: i64,
    /// The most glyphs the buffer may grow to.
    max_len: usize,
}

impl Face {
    /// Shapes one run of left-to-right text. `kerning` false turns off the `kern` feature (SVG's
    /// `kerning="0"` or `font-kerning: none`). Characters the font lacks come out as glyph 0.
    pub fn shape(&self, text: &str, kerning: bool) -> Vec<Shaped> {
        let gdef_t = self.table(self.gdef);
        let gdef = Gdef {
            classes: off16(gdef_t, 4),
            attach: off16(gdef_t, 10),
            sets: if u16_(gdef_t, 2) >= 2 {
                off16(gdef_t, 12)
            } else {
                &[]
            },
        };
        let mut buf: Vec<Info> = Vec::with_capacity(text.len());
        let mut latin = false;
        for (i, c) in text.char_indices() {
            latin |= is_latin(c);
            let cluster = match buf.last() {
                Some(prev) if is_extend(c) => prev.cluster,
                _ => i as u32,
            };
            buf.push(gdef.info(self.glyph_index(c).unwrap_or(0), cluster));
        }
        // HarfBuzz's script: the first character's of a strong script. Common text (digits,
        // punctuation) has no OpenType script tag and falls back to DFLT.
        let script = if latin { *b"latn" } else { *b"zyyy" };
        let n = buf.len();
        let mut s = Shaper {
            gdef,
            lookups: &[],
            gpos: false,
            starts: &[],
            buf,
            pos: Vec::new(),
            ops: (64 * n as i64).max(16384),
            max_len: 64 + 8 * n,
        };

        let gsub = self.table(self.gsub);
        if !gsub.is_empty() {
            s.lookups = off16(gsub, 8);
            s.starts = self.starts[0].get_or_init(|| starts(s.lookups, false, self.num_glyphs()));
            for stage in [&[b"rvrn"][..], &FEATURES[..]] {
                for li in lookups_for(gsub, script, stage, true) {
                    s.apply_lookup(li);
                }
            }
        }

        s.pos = s
            .buf
            .iter()
            .map(|g| Pos {
                xa: self.advance(g.glyph) as i32,
                ..Pos::default()
            })
            .collect();
        let gpos = self.table(self.gpos);
        if !gpos.is_empty() {
            s.lookups = off16(gpos, 8);
            s.gpos = true;
            s.starts = self.starts[1].get_or_init(|| starts(s.lookups, true, self.num_glyphs()));
            for li in lookups_for(gpos, script, &FEATURES, kerning) {
                s.apply_lookup(li);
            }
        }

        // Marks have no advance (GDEF, after GPOS), and their offsets keep them in place.
        for (g, p) in s.buf.iter().zip(s.pos.iter_mut()) {
            if g.class == MARK {
                p.xo -= p.xa;
                p.yo -= p.ya;
                p.xa = 0;
                p.ya = 0;
            }
        }
        // Attached marks: offsets relative to their base's position.
        for i in 0..s.pos.len() {
            let b = s.pos[i].base;
            if b == 0 || b > i {
                continue;
            }
            let j = b - 1;
            let (bx, by) = (s.pos[j].xo, s.pos[j].yo);
            let (ax, ay) = s.pos[j..i]
                .iter()
                .fold((0, 0), |a, p| (a.0 + p.xa, a.1 + p.ya));
            let p = &mut s.pos[i];
            p.xo += bx - ax;
            p.yo += by - ay;
        }

        s.buf
            .iter()
            .zip(&s.pos)
            .map(|(g, p)| Shaped {
                glyph: g.glyph,
                cluster: g.cluster,
                x_advance: p.xa,
                y_advance: p.ya,
                x_offset: p.xo,
                y_offset: p.yo,
            })
            .collect()
    }
}

fn is_latin(c: char) -> bool {
    matches!(c as u32, 0x41..=0x5A | 0x61..=0x7A | 0xAA | 0xBA | 0xC0..=0xD6 | 0xD8..=0xF6 | 0xF8..=0x24F | 0x1E00..=0x1EFF | 0x2C60..=0x2C7F | 0xA720..=0xA7FF | 0xFB00..=0xFB06)
}

/// A character that continues the cluster before it: combining marks, joiners and variation
/// selectors (HarfBuzz's cluster formation, for the scripts this shaper covers).
fn is_extend(c: char) -> bool {
    matches!(c as u32, 0x300..=0x36F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x200C..=0x200D | 0x20D0..=0x20FF | 0xFE00..=0xFE0F | 0xFE20..=0xFE2F)
}

/// The lookup indices of `features` for `script` (else DFLT, dflt, latn) and its default
/// language, sorted and without duplicates. `kern` is skipped when `kerning` is false.
fn lookups_for(t: &[u8], script: [u8; 4], features: &[&[u8; 4]], kerning: bool) -> Vec<u16> {
    let scripts = off16(t, 4);
    let feats = off16(t, 6);
    let n = u16_(scripts, 0) as usize;
    let find = |want: &[u8; 4]| {
        (0..n)
            .map(|i| 2 + 6 * i)
            .find(|&r| &tag(scripts, r) == want)
    };
    let Some(r) = [&script, b"DFLT", b"dflt", b"latn"]
        .into_iter()
        .find_map(find)
    else {
        return Vec::new();
    };
    let lang = off16(off16(scripts, r + 4), 0);
    // A flag per lookup: the lookups in index order, each once.
    let mut on = vec![false; u16_(off16(t, 8), 0) as usize];
    let req = u16_(lang, 2);
    let count = u16_(lang, 4) as usize;
    let indices = (req != 0xFFFF)
        .then_some(req)
        .into_iter()
        .chain((0..count).map(|k| u16_(lang, 6 + 2 * k)));
    for fi in indices {
        let r = 2 + 6 * fi as usize;
        let ft = tag(feats, r);
        if !features.contains(&&ft) || (!kerning && &ft == b"kern") {
            continue;
        }
        let f = off16(feats, r + 4);
        for k in 0..u16_(f, 2) as usize {
            if let Some(b) = on.get_mut(u16_(f, 4 + 2 * k) as usize) {
                *b = true;
            }
        }
    }
    (0..on.len() as u16).filter(|&i| on[i as usize]).collect()
}

/// Per lookup of a LookupList, the glyphs a match can start at, a bit per glyph: the union of
/// each subtable's first coverage table (HarfBuzz keeps a looser digest of the same). Lookups of
/// a type this does not know start anywhere.
fn starts(lookups: &[u8], gpos: bool, num_glyphs: u16) -> Vec<Vec<u64>> {
    let words = (num_glyphs as usize).div_ceil(64);
    let ext = if gpos { 9 } else { 7 };
    (0..u16_(lookups, 0) as usize)
        .map(|li| {
            let t = off16(lookups, 2 + 2 * li);
            let mut bits = vec![0u64; words];
            for k in 0..u16_(t, 4) as usize {
                let mut st = off16(t, 6 + 2 * k);
                let mut kind = u16_(t, 0);
                if kind == ext {
                    kind = u16_(st, 2);
                    st = off32(st, 4);
                }
                let fmt = u16_(st, 0);
                let cov = match (gpos, kind, fmt) {
                    (false, 5, 3) => off16(st, 6),
                    (false, 6, 3) | (true, 8, 3) => off16(st, 6 + 2 * u16_(st, 2) as usize),
                    (true, 7, 3) => off16(st, 6),
                    (false, 1..=6 | 8, _) | (true, 1..=8, _) => off16(st, 2),
                    _ => return vec![!0; words],
                };
                cover(cov, &mut bits);
            }
            bits
        })
        .collect()
}

/// Sets the bits of the glyphs a coverage table covers.
fn cover(t: &[u8], bits: &mut [u64]) {
    let mut set = |g: usize| {
        if let Some(w) = bits.get_mut(g / 64) {
            *w |= 1 << (g % 64);
        }
    };
    let n = u16_(t, 2) as usize;
    match u16_(t, 0) {
        1 => (0..n).for_each(|m| set(u16_(t, 4 + 2 * m) as usize)),
        2 => (0..n)
            .for_each(|m| (u16_(t, 4 + 6 * m)..=u16_(t, 6 + 6 * m)).for_each(|g| set(g as usize))),
        _ => {}
    }
}

/// A context rule: its table, the offsets of its backtrack list, its input list after the first
/// glyph, the input length, its lookahead list and its records (see `context`).
type Rule<'a> = (&'a [u8], Option<usize>, usize, usize, Option<usize>, usize);

/// A ValueRecord's size in bytes.
fn value_size(format: u16) -> usize {
    2 * (format & 0xFF).count_ones() as usize
}

impl<'a> Shaper<'a> {
    fn lookup(&self, li: u16) -> Option<Lookup<'a>> {
        if li >= u16_(self.lookups, 0) {
            return None;
        }
        let t = off16(self.lookups, 2 + 2 * li as usize);
        let flag = u16_(t, 2);
        let n = u16_(t, 4) as usize;
        let set = if flag & 0x10 != 0 {
            u16_(t, 6 + 2 * n)
        } else {
            0
        };
        Some(Lookup {
            t,
            kind: u16_(t, 0),
            flag,
            set,
        })
    }

    /// A lookup's subtables, with extension subtables resolved to (type, table).
    fn subtables(&self, lk: Lookup<'a>) -> impl Iterator<Item = (u16, &'a [u8])> + 'a {
        let ext = if self.gpos { 9 } else { 7 };
        (0..u16_(lk.t, 4) as usize).map(move |k| {
            let st = off16(lk.t, 6 + 2 * k);
            if lk.kind == ext {
                (u16_(st, 2), off32(st, 4))
            } else {
                (lk.kind, st)
            }
        })
    }

    /// Whether a lookup with these flags skips this glyph.
    fn skips(&self, g: &Info, lk: &Lookup) -> bool {
        let f = lk.flag;
        match g.class {
            BASE => f & 2 != 0,
            LIGATURE => f & 4 != 0,
            MARK => {
                f & 8 != 0
                    || (f & 0x10 != 0 && !self.gdef.in_set(lk.set, g.glyph))
                    || (f & 0x10 == 0 && f & 0xFF00 != 0 && (f >> 8) as u8 != g.attach_class)
            }
            _ => false,
        }
    }

    fn next(&self, mut i: usize, lk: &Lookup) -> Option<usize> {
        loop {
            i += 1;
            let g = self.buf.get(i)?;
            if !self.skips(g, lk) {
                return Some(i);
            }
        }
    }

    fn prev(&self, mut i: usize, lk: &Lookup) -> Option<usize> {
        loop {
            i = i.checked_sub(1)?;
            if !self.skips(&self.buf[i], lk) {
                return Some(i);
            }
        }
    }

    /// Applies a lookup to the whole buffer, glyph by glyph.
    fn apply_lookup(&mut self, li: u16) {
        let Some(lk) = self.lookup(li) else { return };
        // Reverse chaining substitution is not supported (Latin fonts do not use it).
        if !self.gpos && lk.kind == 8 {
            return;
        }
        let first = self.starts.get(li as usize).map_or(&[][..], Vec::as_slice);
        // A glyph outside the set cannot start a match (glyphs past the font's count are tried).
        let can_start = |g: u16| {
            first
                .get(g as usize / 64)
                .is_none_or(|w| w >> (g % 64) & 1 != 0)
        };
        let mut i = 0;
        while i < self.buf.len() {
            if !can_start(self.buf[i].glyph) || self.skips(&self.buf[i], &lk) {
                i += 1;
                continue;
            }
            i = self.apply_at(lk, i, 0).unwrap_or(i + 1);
        }
    }

    /// Applies a lookup's first matching subtable at glyph `i`; the position to go on from.
    fn apply_at(&mut self, lk: Lookup<'a>, i: usize, depth: u8) -> Option<usize> {
        for (kind, st) in self.subtables(lk) {
            let r = if self.gpos {
                self.pos_at(kind, st, &lk, i, depth)
            } else {
                self.subst_at(kind, st, &lk, i, depth)
            };
            if r.is_some() {
                return r;
            }
        }
        None
    }

    fn set_glyph(&mut self, i: usize, g: u16) {
        let c = self.buf[i].cluster;
        self.buf[i] = self.gdef.info(g, c);
    }

    fn subst_at(
        &mut self,
        kind: u16,
        st: &'a [u8],
        lk: &Lookup<'a>,
        i: usize,
        depth: u8,
    ) -> Option<usize> {
        let g = self.buf[i].glyph;
        match kind {
            1 => {
                let c = coverage(off16(st, 2), g)?;
                let new = match u16_(st, 0) {
                    1 => g.wrapping_add(u16_(st, 4)),
                    2 if c < u16_(st, 4) => u16_(st, 6 + 2 * c as usize),
                    _ => return None,
                };
                self.set_glyph(i, new);
                Some(i + 1)
            }
            2 => {
                let c = coverage(off16(st, 2), g)?;
                if u16_(st, 0) != 1 || c >= u16_(st, 4) {
                    return None;
                }
                let seq = off16(st, 6 + 2 * c as usize);
                let n = u16_(seq, 0) as usize;
                if n == 0 {
                    self.buf.remove(i);
                    return Some(i);
                }
                if self.buf.len() + n > self.max_len {
                    return None;
                }
                let cluster = self.buf[i].cluster;
                let infos: Vec<Info> = (0..n)
                    .map(|k| self.gdef.info(u16_(seq, 2 + 2 * k), cluster))
                    .collect();
                self.buf.splice(i..=i, infos);
                Some(i + n)
            }
            4 => {
                let c = coverage(off16(st, 2), g)?;
                if u16_(st, 0) != 1 || c >= u16_(st, 4) {
                    return None;
                }
                let set = off16(st, 6 + 2 * c as usize);
                'lig: for k in 0..u16_(set, 0) as usize {
                    let lig = off16(set, 2 + 2 * k);
                    let comps = u16_(lig, 2) as usize;
                    if comps == 0 {
                        continue;
                    }
                    let mut at = Vec::with_capacity(comps);
                    let mut j = i;
                    for m in 0..comps - 1 {
                        match self.next(j, lk) {
                            Some(n) if self.buf[n].glyph == u16_(lig, 4 + 2 * m) => j = n,
                            _ => continue 'lig,
                        }
                        at.push(j);
                    }
                    let cluster = self.buf[i..=j].iter().map(|x| x.cluster).min().unwrap_or(0);
                    for x in &mut self.buf[i..=j] {
                        x.cluster = cluster;
                    }
                    self.set_glyph(i, u16_(lig, 0));
                    for &p in at.iter().rev() {
                        self.buf.remove(p);
                    }
                    return Some(j + 1 - at.len());
                }
                None
            }
            5 | 6 => self.context(st, kind == 6, lk, i, depth),
            _ => None,
        }
    }

    fn value(&self, p: &mut Pos, t: &[u8], o: usize, format: u16) {
        let mut o = o;
        let mut read = |bit: u16| -> i32 {
            if format & bit != 0 {
                let v = i16_(t, o) as i32;
                o += 2;
                v
            } else {
                0
            }
        };
        p.xo += read(1);
        p.yo += read(2);
        p.xa += read(4);
        p.ya += read(8);
    }

    fn pos_at(
        &mut self,
        kind: u16,
        st: &'a [u8],
        lk: &Lookup<'a>,
        i: usize,
        depth: u8,
    ) -> Option<usize> {
        let g = self.buf[i].glyph;
        match kind {
            1 => {
                let c = coverage(off16(st, 2), g)?;
                let vf = u16_(st, 4);
                let o = match u16_(st, 0) {
                    1 => 6,
                    2 if c < u16_(st, 6) => 8 + c as usize * value_size(vf),
                    _ => return None,
                };
                let mut p = self.pos[i];
                self.value(&mut p, st, o, vf);
                self.pos[i] = p;
                Some(i + 1)
            }
            2 => {
                let c = coverage(off16(st, 2), g)?;
                let j = self.next(i, lk)?;
                let g2 = self.buf[j].glyph;
                let (vf1, vf2) = (u16_(st, 4), u16_(st, 6));
                let (s1, s2) = (value_size(vf1), value_size(vf2));
                let (t, o) = match u16_(st, 0) {
                    1 => {
                        if c >= u16_(st, 8) {
                            return None;
                        }
                        let set = off16(st, 10 + 2 * c as usize);
                        let rec = 2 + s1 + s2;
                        let (mut lo, mut hi) = (0, u16_(set, 0) as usize);
                        let mut found = None;
                        while lo < hi {
                            let m = (lo + hi) / 2;
                            let v = u16_(set, 2 + rec * m);
                            if v == g2 {
                                found = Some(2 + rec * m + 2);
                                break;
                            }
                            if v < g2 { lo = m + 1 } else { hi = m }
                        }
                        (set, found?)
                    }
                    2 => {
                        let c1 = class(off16(st, 8), g) as usize;
                        let c2 = class(off16(st, 10), g2) as usize;
                        let (n1, n2) = (u16_(st, 12) as usize, u16_(st, 14) as usize);
                        if c1 >= n1 || c2 >= n2 {
                            return None;
                        }
                        (st, 16 + (c1 * n2 + c2) * (s1 + s2))
                    }
                    _ => return None,
                };
                let (mut p1, mut p2) = (self.pos[i], self.pos[j]);
                self.value(&mut p1, t, o, vf1);
                self.value(&mut p2, t, o + s1, vf2);
                self.pos[i] = p1;
                self.pos[j] = p2;
                Some(if vf2 != 0 { j + 1 } else { j })
            }
            4..=6 => {
                let mi = coverage(off16(st, 2), g)? as usize;
                let j = if kind == 6 {
                    let j = self.prev(i, lk)?;
                    if self.buf[j].class != MARK {
                        return None;
                    }
                    j
                } else {
                    (0..i).rev().find(|&j| self.buf[j].class != MARK)?
                };
                let bi = coverage(off16(st, 4), self.buf[j].glyph)? as usize;
                let classes = u16_(st, 6) as usize;
                let marks = off16(st, 8);
                if mi >= u16_(marks, 0) as usize {
                    return None;
                }
                let mc = u16_(marks, 2 + 4 * mi) as usize;
                let ma = off16(marks, 2 + 4 * mi + 2);
                if mc >= classes {
                    return None;
                }
                let bases = off16(st, 10);
                if bi >= u16_(bases, 0) as usize {
                    return None;
                }
                let ba = if kind == 5 {
                    // A ligature's last component (components are not tracked).
                    let attach = off16(bases, 2 + 2 * bi);
                    let comps = u16_(attach, 0) as usize;
                    if comps == 0 {
                        return None;
                    }
                    off16(attach, 2 + 2 * ((comps - 1) * classes + mc))
                } else {
                    off16(bases, 2 + 2 * (bi * classes + mc))
                };
                if ba.is_empty() || ma.is_empty() {
                    return None;
                }
                let p = &mut self.pos[i];
                p.xo = (i16_(ba, 2) - i16_(ma, 2)) as i32;
                p.yo = (i16_(ba, 4) - i16_(ma, 4)) as i32;
                p.base = j + 1;
                Some(i + 1)
            }
            7 | 8 => self.context(st, kind == 8, lk, i, depth),
            _ => None,
        }
    }

    /// Sequence context (GSUB 5, GPOS 7) and chained sequence context (GSUB 6, GPOS 8), formats
    /// 1 to 3.
    fn context(
        &mut self,
        st: &'a [u8],
        chained: bool,
        lk: &Lookup<'a>,
        i: usize,
        depth: u8,
    ) -> Option<usize> {
        let g = self.buf[i].glyph;
        let format = u16_(st, 0);
        // How the backtrack, input and lookahead values compare with a glyph: by id (format 1),
        // by class (format 2, one ClassDef each) or by a coverage table at that offset (3).
        let (mode, cds): (u8, [&[u8]; 3]) = match format {
            1 => (1, [&[]; 3]),
            2 if chained => (2, [off16(st, 4), off16(st, 6), off16(st, 8)]),
            2 => (2, [off16(st, 4); 3]),
            3 => (3, [&[]; 3]),
            _ => return None,
        };
        let matches = |which: usize, v: u16, glyph: u16| match mode {
            1 => v == glyph,
            2 => class(cds[which], glyph) == v,
            _ => coverage(sub(st, v as usize), glyph).is_some(),
        };
        // Each rule as (table, backtrack list, input list after the first glyph, input length,
        // lookahead list, records); a list is the offset of its count (None: not chained), the
        // input list the offset of its first value.
        let mut rules: Vec<Rule> = Vec::new();
        if format == 3 {
            if chained {
                let back = 2;
                let input = back + 2 + 2 * u16_(st, back) as usize;
                let n = u16_(st, input) as usize;
                let ahead = input + 2 + 2 * n;
                let records = ahead + 2 + 2 * u16_(st, ahead) as usize;
                if n == 0 || coverage(off16(st, input + 2), g).is_none() {
                    return None;
                }
                rules.push((st, Some(back), input + 4, n, Some(ahead), records));
            } else {
                let n = u16_(st, 2) as usize;
                if n == 0 || coverage(off16(st, 6), g).is_none() {
                    return None;
                }
                // glyphCount, seqLookupCount, coverages[glyphCount], records: the record count
                // is read from offset 4 below.
                rules.push((st, None, 8, n, None, 6 + 2 * n));
            }
        } else {
            let cov = coverage(off16(st, 2), g)?;
            let (index, sets_at) = match (format, chained) {
                (1, _) => (cov as usize, 4),
                (_, true) => (class(cds[1], g) as usize, 10),
                (_, false) => (class(cds[1], g) as usize, 6),
            };
            if index >= u16_(st, sets_at) as usize {
                return None;
            }
            let set = off16(st, sets_at + 2 + 2 * index);
            for k in 0..u16_(set, 0) as usize {
                let t = off16(set, 2 + 2 * k);
                if chained {
                    let input = 2 + 2 * u16_(t, 0) as usize;
                    let n = u16_(t, input) as usize;
                    let ahead = input + 2 * n.max(1);
                    let records = ahead + 2 + 2 * u16_(t, ahead) as usize;
                    rules.push((t, Some(0), input + 2, n, Some(ahead), records));
                } else {
                    // glyphCount, seqLookupCount, input[glyphCount - 1], records.
                    let n = u16_(t, 0) as usize;
                    rules.push((t, None, 4, n, None, 2 + 2 * n));
                }
            }
        }
        for (t, back, input, n, ahead, records) in rules {
            if n == 0 {
                continue;
            }
            let mut m = vec![i];
            let mut j = i;
            for k in 0..n - 1 {
                match self.next(j, lk) {
                    Some(x) if matches(1, u16_(t, input + 2 * k), self.buf[x].glyph) => {
                        j = x;
                        m.push(x);
                    }
                    _ => break,
                }
            }
            if m.len() < n {
                continue;
            }
            let mut ok = true;
            if let Some(back) = back {
                let mut b = i;
                for k in 0..u16_(t, back) as usize {
                    match self.prev(b, lk) {
                        Some(x) if matches(0, u16_(t, back + 2 + 2 * k), self.buf[x].glyph) => {
                            b = x
                        }
                        _ => {
                            ok = false;
                            break;
                        }
                    }
                }
            }
            if let (true, Some(ahead)) = (ok, ahead) {
                let mut a = j;
                for k in 0..u16_(t, ahead) as usize {
                    match self.next(a, lk) {
                        Some(x) if matches(2, u16_(t, ahead + 2 + 2 * k), self.buf[x].glyph) => {
                            a = x
                        }
                        _ => {
                            ok = false;
                            break;
                        }
                    }
                }
            }
            if !ok {
                continue;
            }
            // Chained rules keep the record count before the records; unchained ones keep it in
            // the rule's header (format 3: offset 4; formats 1 and 2: offset 2).
            let (count, at) = match (chained, format) {
                (true, _) => (u16_(t, records) as usize, records + 2),
                (false, 3) => (u16_(t, 4) as usize, records),
                (false, _) => (u16_(t, 2) as usize, records),
            };
            let recs: Vec<(usize, u16)> = (0..count)
                .map(|k| (u16_(t, at + 4 * k) as usize, u16_(t, at + 4 * k + 2)))
                .collect();
            return Some(self.apply_records(m, j + 1, &recs, depth));
        }
        None
    }

    /// Applies a context rule's nested lookups at the matched positions, tracking the positions
    /// as the buffer grows and shrinks (HarfBuzz's `apply_lookup`). Returns where to go on from.
    fn apply_records(
        &mut self,
        mut m: Vec<usize>,
        end: usize,
        records: &[(usize, u16)],
        depth: u8,
    ) -> usize {
        let mut end = end as isize;
        if depth >= MAX_NESTING {
            return end as usize;
        }
        for &(idx, li) in records {
            if idx >= m.len() || self.ops <= 0 {
                continue;
            }
            self.ops -= 1;
            let at = m[idx];
            if at >= self.buf.len() {
                continue;
            }
            let Some(lk) = self.lookup(li) else { continue };
            let before = self.buf.len() as isize;
            if self.apply_at(lk, at, depth + 1).is_none() {
                continue;
            }
            let mut delta = self.buf.len() as isize - before;
            if delta == 0 {
                continue;
            }
            end += delta;
            if end < at as isize {
                delta += at as isize - end;
                end = at as isize;
            }
            let count = m.len() as isize;
            let mut next = idx as isize + 1;
            if delta < 0 {
                delta = delta.max(next - count);
                next -= delta;
            }
            // Shift the positions after `next` by `delta` entries, then fill and fix up.
            let tail: Vec<usize> = m[next as usize..].to_vec();
            let new_count = (count + delta) as usize;
            m.truncate((next + delta).max(0) as usize);
            m.resize((next + delta) as usize, 0);
            m.extend(tail);
            m.truncate(new_count);
            let next2 = (next + delta) as usize;
            for k in idx + 1..next2.min(m.len()) {
                m[k] = m[k - 1] + 1;
            }
            for v in m.iter_mut().skip(next2) {
                *v = (*v as isize + delta) as usize;
            }
        }
        end.max(0) as usize
    }
}
