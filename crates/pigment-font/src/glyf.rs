//! Glyph outlines from `glyf` and `loca`: simple glyphs' quadratic contours, and composite
//! glyphs' transformed components. The contour walk is ttf-parser's, so the outline has the same
//! segments as the one resvg draws.

use crate::Face;
use crate::data::{i16_, u8_, u16_, u32_};

/// Receives an outline in font units (y up).
pub trait Outline {
    fn move_to(&mut self, x: f32, y: f32);
    fn line_to(&mut self, x: f32, y: f32);
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32);
    fn close(&mut self);
}

/// Components nest at most this deep (also stops cycles).
const MAX_DEPTH: u8 = 32;

/// `[a b c d e f]`: x' = a x + c y + e, y' = b x + d y + f.
type Tf = [f32; 6];
const IDENTITY: Tf = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

fn combine(t1: &Tf, t2: &Tf) -> Tf {
    [
        t1[0] * t2[0] + t1[2] * t2[1],
        t1[1] * t2[0] + t1[3] * t2[1],
        t1[0] * t2[2] + t1[2] * t2[3],
        t1[1] * t2[2] + t1[3] * t2[3],
        t1[0] * t2[4] + t1[2] * t2[5] + t1[4],
        t1[1] * t2[4] + t1[3] * t2[5] + t1[5],
    ]
}

impl Face {
    /// Writes a glyph's outline to `out`; false when the glyph has none (a space, a glyph
    /// outside the font, or malformed data).
    pub fn outline(&self, g: u16, out: &mut dyn Outline) -> bool {
        let mut b = Builder {
            out,
            tf: IDENTITY,
            any: false,
            first_on: None,
            first_off: None,
            last_off: None,
        };
        self.outline_into(g, &mut b, 0);
        b.any
    }

    fn glyph_data(&self, g: u16) -> Option<&[u8]> {
        if g >= self.num_glyphs {
            return None;
        }
        let l = self.table(self.loca);
        let g = g as usize;
        let (a, b) = if self.loca_long {
            (u32_(l, 4 * g) as usize, u32_(l, 4 * g + 4) as usize)
        } else {
            (2 * u16_(l, 2 * g) as usize, 2 * u16_(l, 2 * g + 2) as usize)
        };
        if a >= b {
            return None;
        }
        self.table(self.glyf).get(a..b)
    }

    fn outline_into(&self, g: u16, b: &mut Builder, depth: u8) {
        if depth >= MAX_DEPTH {
            return;
        }
        let Some(d) = self.glyph_data(g) else { return };
        let contours = i16_(d, 0);
        if contours > 0 {
            simple(&d[10.min(d.len())..], contours as usize, b);
        } else if contours < 0 {
            let mut o = 10;
            loop {
                let flags = u16_(d, o);
                let gid = u16_(d, o + 2);
                o += 4;
                if o > d.len() {
                    return;
                }
                let mut ts = IDENTITY;
                let words = flags & 1 != 0;
                if flags & 2 != 0 {
                    if words {
                        ts[4] = i16_(d, o) as f32;
                        ts[5] = i16_(d, o + 2) as f32;
                    } else {
                        ts[4] = u8_(d, o) as i8 as f32;
                        ts[5] = u8_(d, o + 1) as i8 as f32;
                    }
                }
                // Point-matching arguments are skipped (not supported), as ttf-parser does.
                o += if words { 4 } else { 2 };
                let f2 = |o: usize| i16_(d, o) as f32 / 16384.0;
                if flags & 0x80 != 0 {
                    ts[0..4].copy_from_slice(&[f2(o), f2(o + 2), f2(o + 4), f2(o + 6)]);
                    o += 8;
                } else if flags & 0x40 != 0 {
                    ts[0] = f2(o);
                    ts[3] = f2(o + 2);
                    o += 4;
                } else if flags & 0x08 != 0 {
                    ts[0] = f2(o);
                    ts[3] = ts[0];
                    o += 2;
                }
                let saved = b.tf;
                b.tf = combine(&saved, &ts);
                self.outline_into(gid, b, depth + 1);
                b.tf = saved;
                if flags & 0x20 == 0 {
                    return;
                }
            }
        }
    }
}

/// A simple glyph's points (the data after the header), pushed to the builder.
fn simple(d: &[u8], contours: usize, b: &mut Builder) {
    let ends = |i: usize| u16_(d, 2 * i) as usize;
    let points = ends(contours - 1) + 1;
    let mut o = 2 * contours;
    o += 2 + u16_(d, o) as usize;
    // Flags, with repeats.
    let mut flags = Vec::with_capacity(points);
    while flags.len() < points {
        if o >= d.len() {
            return;
        }
        let f = d[o];
        o += 1;
        let mut n = 1;
        if f & 8 != 0 {
            n += u8_(d, o) as usize;
            o += 1;
        }
        for _ in 0..n.min(points - flags.len()) {
            flags.push(f);
        }
    }
    let coords = |o: &mut usize, short: u8, same: u8| -> Vec<i16> {
        let mut v = 0i16;
        flags
            .iter()
            .map(|&f| {
                let dv = if f & short != 0 {
                    let x = u8_(d, *o) as i16;
                    *o += 1;
                    if f & same != 0 { x } else { -x }
                } else if f & same != 0 {
                    0
                } else {
                    let x = i16_(d, *o);
                    *o += 2;
                    x
                };
                v = v.wrapping_add(dv);
                v
            })
            .collect()
    };
    let xs = coords(&mut o, 2, 0x10);
    let ys = coords(&mut o, 4, 0x20);
    let mut contour = 0;
    for i in 0..points {
        let last = contour < contours && i == ends(contour);
        if last {
            contour += 1;
        }
        b.push(xs[i] as f32, ys[i] as f32, flags[i] & 1 != 0, last);
    }
}

#[derive(Clone, Copy)]
struct P(f32, f32);

impl P {
    fn mid(self, o: P) -> P {
        // As ttf-parser's `lerp(o, 0.5)`.
        P(self.0 + 0.5 * (o.0 - self.0), self.1 + 0.5 * (o.1 - self.1))
    }
}

struct Builder<'a> {
    out: &'a mut dyn Outline,
    tf: Tf,
    any: bool,
    first_on: Option<P>,
    first_off: Option<P>,
    last_off: Option<P>,
}

impl Builder<'_> {
    fn map(&self, p: P) -> (f32, f32) {
        let t = &self.tf;
        if *t == IDENTITY {
            (p.0, p.1)
        } else {
            (
                t[0] * p.0 + t[2] * p.1 + t[4],
                t[1] * p.0 + t[3] * p.1 + t[5],
            )
        }
    }

    fn move_to(&mut self, p: P) {
        let (x, y) = self.map(p);
        self.any = true;
        self.out.move_to(x, y);
    }

    fn line_to(&mut self, p: P) {
        let (x, y) = self.map(p);
        self.out.line_to(x, y);
    }

    fn quad_to(&mut self, c: P, p: P) {
        let (x1, y1) = self.map(c);
        let (x, y) = self.map(p);
        self.out.quad_to(x1, y1, x, y);
    }

    fn push(&mut self, x: f32, y: f32, on: bool, last: bool) {
        let p = P(x, y);
        if self.first_on.is_none() {
            if on {
                self.first_on = Some(p);
                self.move_to(p);
            } else if let Some(off) = self.first_off {
                let mid = off.mid(p);
                self.first_on = Some(mid);
                self.last_off = Some(p);
                self.move_to(mid);
            } else {
                self.first_off = Some(p);
            }
        } else {
            match (self.last_off, on) {
                (Some(off), true) => {
                    self.last_off = None;
                    self.quad_to(off, p);
                }
                (Some(off), false) => {
                    self.last_off = Some(p);
                    self.quad_to(off, off.mid(p));
                }
                (None, true) => self.line_to(p),
                (None, false) => self.last_off = Some(p),
            }
        }
        if last {
            self.finish();
        }
    }

    fn finish(&mut self) {
        if let (Some(o1), Some(o2)) = (self.first_off, self.last_off) {
            self.last_off = None;
            self.quad_to(o2, o2.mid(o1));
        }
        if let (Some(p), Some(o1)) = (self.first_on, self.first_off) {
            self.quad_to(o1, p);
        } else if let (Some(p), Some(o2)) = (self.first_on, self.last_off) {
            self.quad_to(o2, p);
        } else if let Some(p) = self.first_on {
            self.line_to(p);
        }
        let had = self.first_on.is_some();
        self.first_on = None;
        self.first_off = None;
        self.last_off = None;
        if had {
            self.out.close();
        }
    }
}
