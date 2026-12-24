//! Attribute value grammars: numbers, lengths, colours, transforms, path data and point lists.
//!
//! Every parser here is total: malformed input gives `None` (or, for path data and point
//! lists, the valid prefix, as SVG's error handling asks), never a panic.

use pigment_render::cmd::{Matrix, Segment};

/// A byte cursor over a value.
pub struct Stream<'a> {
    b: &'a [u8],
    pub pos: usize,
}

impl<'a> Stream<'a> {
    pub fn new(s: &'a str) -> Self {
        Stream {
            b: s.as_bytes(),
            pos: 0,
        }
    }

    #[inline(always)]
    pub fn at_end(&self) -> bool {
        self.pos >= self.b.len()
    }

    #[inline(always)]
    pub fn peek(&self) -> Option<u8> {
        self.b.get(self.pos).copied()
    }

    #[inline(always)]
    pub fn skip_spaces(&mut self) {
        while self
            .peek()
            .is_some_and(|c| matches!(c, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c'))
        {
            self.pos += 1;
        }
    }

    /// Spaces, then at most one comma, then spaces.
    #[inline(always)]
    pub fn skip_comma_spaces(&mut self) {
        self.skip_spaces();
        if self.peek() == Some(b',') {
            self.pos += 1;
            self.skip_spaces();
        }
    }

    #[inline(always)]
    pub fn eat(&mut self, c: u8) -> bool {
        if self.peek() == Some(c) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    pub fn rest(&self) -> &'a [u8] {
        &self.b[self.pos.min(self.b.len())..]
    }

    /// An SVG number (sign, digits, fraction, exponent). An `e` followed by `m` or `x` is not an
    /// exponent (it starts the `em`/`ex` unit).
    pub fn number(&mut self) -> Option<f64> {
        let b = self.b;
        let start = self.pos;
        let mut i = self.pos;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        let int_start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        let mut digits = i > int_start;
        if i < b.len() && b[i] == b'.' {
            let f = i + 1;
            let mut k = f;
            while k < b.len() && b[k].is_ascii_digit() {
                k += 1;
            }
            if k > f {
                digits = true;
                i = k;
            } else if digits {
                i = f;
            }
        }
        if !digits {
            return None;
        }
        if i < b.len()
            && (b[i] == b'e' || b[i] == b'E')
            && !matches!(b.get(i + 1), Some(b'm' | b'x'))
        {
            let mut k = i + 1;
            if k < b.len() && (b[k] == b'+' || b[k] == b'-') {
                k += 1;
            }
            let ds = k;
            while k < b.len() && b[k].is_ascii_digit() {
                k += 1;
            }
            if k > ds {
                i = k;
            }
        }
        let v = match fast_number(&b[start..i]) {
            Some(v) => v,
            None => std::str::from_utf8(&b[start..i]).ok()?.parse().ok()?,
        };
        if !v.is_finite() {
            return None;
        }
        self.pos = i;
        Some(v)
    }

    /// A path-data flag: a single `0` or `1`.
    fn flag(&mut self) -> Option<bool> {
        let v = match self.peek()? {
            b'0' => false,
            b'1' => true,
            _ => return None,
        };
        self.pos += 1;
        Some(v)
    }
}

/// A number already checked against the SVG grammar, by Clinger's fast path: exact when the
/// digits fit in 15 and the power of ten is at most 22 (both are then exact doubles, and one
/// division rounds correctly). `None` sends the caller to the standard library's parser.
fn fast_number(b: &[u8]) -> Option<f64> {
    let mut i = 0;
    let neg = match b.first() {
        Some(b'-') => {
            i = 1;
            true
        }
        Some(b'+') => {
            i = 1;
            false
        }
        _ => false,
    };
    let mut mant: u64 = 0;
    let mut digits = 0;
    let mut scale: i32 = 0;
    let mut seen_dot = false;
    while i < b.len() {
        match b[i] {
            c @ b'0'..=b'9' => {
                if mant == 0 && c == b'0' {
                    // Leading zeros are free.
                } else {
                    digits += 1;
                    if digits > 15 {
                        return None;
                    }
                    mant = mant * 10 + u64::from(c - b'0');
                }
                if seen_dot {
                    scale -= 1;
                }
            }
            b'.' if !seen_dot => seen_dot = true,
            _ => break,
        }
        i += 1;
    }
    if i < b.len() {
        // An exponent: `e`, optional sign, digits.
        let mut j = i + 1;
        let eneg = match b.get(j) {
            Some(b'-') => {
                j += 1;
                true
            }
            Some(b'+') => {
                j += 1;
                false
            }
            _ => false,
        };
        let mut e: i32 = 0;
        while j < b.len() {
            e = e.checked_mul(10)?.checked_add(i32::from(b[j] - b'0'))?;
            j += 1;
        }
        scale += if eneg { -e } else { e };
    }
    const POW10: [f64; 23] = [
        1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16,
        1e17, 1e18, 1e19, 1e20, 1e21, 1e22,
    ];
    let m = mant as f64;
    let v = if scale >= 0 {
        m * *POW10.get(scale as usize)?
    } else {
        m / *POW10.get((-scale) as usize)?
    };
    // A positive power times a 15-digit mantissa may round; keep it exact.
    if scale > 0 && m * POW10[scale as usize] > 9_007_199_254_740_992.0 {
        return None;
    }
    Some(if neg { -v } else { v })
}

/// A number with nothing after it but spaces.
pub fn number(s: &str) -> Option<f64> {
    let mut st = Stream::new(s);
    st.skip_spaces();
    let v = st.number()?;
    st.skip_spaces();
    st.at_end().then_some(v)
}

/// A whitespace or comma separated number list; `None` if any item is malformed.
pub fn number_list(s: &str) -> Option<Vec<f64>> {
    let mut st = Stream::new(s);
    let mut out = Vec::new();
    st.skip_spaces();
    while !st.at_end() {
        out.push(st.number()?);
        st.skip_comma_spaces();
    }
    Some(out)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Unit {
    None,
    Px,
    Percent,
    Em,
    Ex,
    In,
    Cm,
    Mm,
    Pt,
    Pc,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Length {
    pub value: f64,
    pub unit: Unit,
}

impl Length {
    pub const fn new(value: f64, unit: Unit) -> Self {
        Length { value, unit }
    }
}

/// Reads one length (number and optional unit) from the stream.
pub fn length_at(st: &mut Stream) -> Option<Length> {
    let value = st.number()?;
    let r = st.rest();
    let (unit, n) = if r.first() == Some(&b'%') {
        (Unit::Percent, 1)
    } else if r.len() >= 2 {
        let u = [r[0].to_ascii_lowercase(), r[1].to_ascii_lowercase()];
        match &u {
            b"px" => (Unit::Px, 2),
            b"em" => (Unit::Em, 2),
            b"ex" => (Unit::Ex, 2),
            b"in" => (Unit::In, 2),
            b"cm" => (Unit::Cm, 2),
            b"mm" => (Unit::Mm, 2),
            b"pt" => (Unit::Pt, 2),
            b"pc" => (Unit::Pc, 2),
            _ => (Unit::None, 0),
        }
    } else {
        (Unit::None, 0)
    };
    st.pos += n;
    Some(Length { value, unit })
}

/// A single length with nothing after it but spaces.
pub fn length(s: &str) -> Option<Length> {
    let mut st = Stream::new(s);
    st.skip_spaces();
    let l = length_at(&mut st)?;
    st.skip_spaces();
    st.at_end().then_some(l)
}

/// A whitespace or comma separated length list.
pub fn length_list(s: &str) -> Option<Vec<Length>> {
    let mut st = Stream::new(s);
    let mut out = Vec::new();
    st.skip_spaces();
    while !st.at_end() {
        out.push(length_at(&mut st)?);
        st.skip_comma_spaces();
    }
    Some(out)
}

/// Straight RGBA, each 0..1.
pub type Rgba = [f32; 4];

/// A CSS colour: named, `#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`, `rgb()`/`rgba()` (numbers or
/// percentages), `hsl()`/`hsla()`, `transparent`. `currentColor` is the caller's (it needs the
/// cascade).
pub fn color(s: &str) -> Option<Rgba> {
    let s = s.trim();
    if let Some(h) = s.strip_prefix('#') {
        if h.len() > 8 {
            return None;
        }
        let mut d = [0u8; 8];
        for (o, c) in d.iter_mut().zip(h.bytes()) {
            *o = (c as char).to_digit(16)? as u8;
        }
        let d = &d[..h.len()];
        let c = |hi: u8, lo: u8| f32::from(hi * 16 + lo) / 255.0;
        return match d.len() {
            3 => Some([c(d[0], d[0]), c(d[1], d[1]), c(d[2], d[2]), 1.0]),
            4 => Some([c(d[0], d[0]), c(d[1], d[1]), c(d[2], d[2]), c(d[3], d[3])]),
            6 => Some([c(d[0], d[1]), c(d[2], d[3]), c(d[4], d[5]), 1.0]),
            8 => Some([c(d[0], d[1]), c(d[2], d[3]), c(d[4], d[5]), c(d[6], d[7])]),
            _ => None,
        };
    }
    let lower = s.to_ascii_lowercase();
    if let Some(open) = lower.find('(') {
        let func = lower[..open].trim();
        let inner = lower[open + 1..].strip_suffix(')')?;
        return func_color(func, inner);
    }
    if lower == "transparent" {
        return Some([0.0, 0.0, 0.0, 0.0]);
    }
    named(&lower).map(|[r, g, b]| {
        [
            f32::from(r) / 255.0,
            f32::from(g) / 255.0,
            f32::from(b) / 255.0,
            1.0,
        ]
    })
}

fn func_color(func: &str, inner: &str) -> Option<Rgba> {
    // Items separated by commas, spaces or a slash (CSS Color 4).
    let mut items: Vec<(f64, bool)> = Vec::new();
    for tok in inner
        .split(|c: char| c == ',' || c == '/' || c.is_ascii_whitespace())
        .filter(|t| !t.is_empty())
    {
        let (num, pct) = match tok.strip_suffix('%') {
            Some(n) => (n, true),
            None => (tok.strip_suffix("deg").unwrap_or(tok), false),
        };
        items.push((number(num)?, pct));
    }
    if items.len() != 3 && items.len() != 4 {
        return None;
    }
    let alpha = items.get(3).map_or(1.0, |&(v, pct)| {
        if pct { v / 100.0 } else { v }.clamp(0.0, 1.0)
    }) as f32;
    match func {
        "rgb" | "rgba" => {
            // The three channels must all be numbers or all percentages, and a percentage alpha
            // goes only with percentage channels (resvg 0.50's svgtypes).
            let pct = items[0].1;
            if items[..3].iter().any(|i| i.1 != pct) || items.get(3).is_some_and(|a| a.1 && !pct) {
                return None;
            }
            let ch = |(v, pct): (f64, bool)| {
                let v = if pct { v * 255.0 / 100.0 } else { v };
                (v.round().clamp(0.0, 255.0) / 255.0) as f32
            };
            Some([ch(items[0]), ch(items[1]), ch(items[2]), alpha])
        }
        "hsl" | "hsla" => {
            let h = items[0].0.rem_euclid(360.0) / 360.0;
            let s = (items[1].0 / 100.0).clamp(0.0, 1.0);
            let l = (items[2].0 / 100.0).clamp(0.0, 1.0);
            let t2 = if l <= 0.5 {
                l * (s + 1.0)
            } else {
                l + s - l * s
            };
            let t1 = l * 2.0 - t2;
            let hue = |mut h: f64| {
                if h < 0.0 {
                    h += 1.0;
                }
                if h > 1.0 {
                    h -= 1.0;
                }
                if h * 6.0 < 1.0 {
                    t1 + (t2 - t1) * h * 6.0
                } else if h * 2.0 < 1.0 {
                    t2
                } else if h * 3.0 < 2.0 {
                    t1 + (t2 - t1) * (2.0 / 3.0 - h) * 6.0
                } else {
                    t1
                }
            };
            let ch = |v: f64| ((v * 255.0).round().clamp(0.0, 255.0) / 255.0) as f32;
            Some([
                ch(hue(h + 1.0 / 3.0)),
                ch(hue(h)),
                ch(hue(h - 1.0 / 3.0)),
                alpha,
            ])
        }
        _ => None,
    }
}

/// The 147 SVG/CSS colour keywords.
fn named(name: &str) -> Option<[u8; 3]> {
    const NAMES: &[(&str, [u8; 3])] = &[
        ("aliceblue", [240, 248, 255]),
        ("antiquewhite", [250, 235, 215]),
        ("aqua", [0, 255, 255]),
        ("aquamarine", [127, 255, 212]),
        ("azure", [240, 255, 255]),
        ("beige", [245, 245, 220]),
        ("bisque", [255, 228, 196]),
        ("black", [0, 0, 0]),
        ("blanchedalmond", [255, 235, 205]),
        ("blue", [0, 0, 255]),
        ("blueviolet", [138, 43, 226]),
        ("brown", [165, 42, 42]),
        ("burlywood", [222, 184, 135]),
        ("cadetblue", [95, 158, 160]),
        ("chartreuse", [127, 255, 0]),
        ("chocolate", [210, 105, 30]),
        ("coral", [255, 127, 80]),
        ("cornflowerblue", [100, 149, 237]),
        ("cornsilk", [255, 248, 220]),
        ("crimson", [220, 20, 60]),
        ("cyan", [0, 255, 255]),
        ("darkblue", [0, 0, 139]),
        ("darkcyan", [0, 139, 139]),
        ("darkgoldenrod", [184, 134, 11]),
        ("darkgray", [169, 169, 169]),
        ("darkgreen", [0, 100, 0]),
        ("darkgrey", [169, 169, 169]),
        ("darkkhaki", [189, 183, 107]),
        ("darkmagenta", [139, 0, 139]),
        ("darkolivegreen", [85, 107, 47]),
        ("darkorange", [255, 140, 0]),
        ("darkorchid", [153, 50, 204]),
        ("darkred", [139, 0, 0]),
        ("darksalmon", [233, 150, 122]),
        ("darkseagreen", [143, 188, 143]),
        ("darkslateblue", [72, 61, 139]),
        ("darkslategray", [47, 79, 79]),
        ("darkslategrey", [47, 79, 79]),
        ("darkturquoise", [0, 206, 209]),
        ("darkviolet", [148, 0, 211]),
        ("deeppink", [255, 20, 147]),
        ("deepskyblue", [0, 191, 255]),
        ("dimgray", [105, 105, 105]),
        ("dimgrey", [105, 105, 105]),
        ("dodgerblue", [30, 144, 255]),
        ("firebrick", [178, 34, 34]),
        ("floralwhite", [255, 250, 240]),
        ("forestgreen", [34, 139, 34]),
        ("fuchsia", [255, 0, 255]),
        ("gainsboro", [220, 220, 220]),
        ("ghostwhite", [248, 248, 255]),
        ("gold", [255, 215, 0]),
        ("goldenrod", [218, 165, 32]),
        ("gray", [128, 128, 128]),
        ("grey", [128, 128, 128]),
        ("green", [0, 128, 0]),
        ("greenyellow", [173, 255, 47]),
        ("honeydew", [240, 255, 240]),
        ("hotpink", [255, 105, 180]),
        ("indianred", [205, 92, 92]),
        ("indigo", [75, 0, 130]),
        ("ivory", [255, 255, 240]),
        ("khaki", [240, 230, 140]),
        ("lavender", [230, 230, 250]),
        ("lavenderblush", [255, 240, 245]),
        ("lawngreen", [124, 252, 0]),
        ("lemonchiffon", [255, 250, 205]),
        ("lightblue", [173, 216, 230]),
        ("lightcoral", [240, 128, 128]),
        ("lightcyan", [224, 255, 255]),
        ("lightgoldenrodyellow", [250, 250, 210]),
        ("lightgray", [211, 211, 211]),
        ("lightgreen", [144, 238, 144]),
        ("lightgrey", [211, 211, 211]),
        ("lightpink", [255, 182, 193]),
        ("lightsalmon", [255, 160, 122]),
        ("lightseagreen", [32, 178, 170]),
        ("lightskyblue", [135, 206, 250]),
        ("lightslategray", [119, 136, 153]),
        ("lightslategrey", [119, 136, 153]),
        ("lightsteelblue", [176, 196, 222]),
        ("lightyellow", [255, 255, 224]),
        ("lime", [0, 255, 0]),
        ("limegreen", [50, 205, 50]),
        ("linen", [250, 240, 230]),
        ("magenta", [255, 0, 255]),
        ("maroon", [128, 0, 0]),
        ("mediumaquamarine", [102, 205, 170]),
        ("mediumblue", [0, 0, 205]),
        ("mediumorchid", [186, 85, 211]),
        ("mediumpurple", [147, 112, 219]),
        ("mediumseagreen", [60, 179, 113]),
        ("mediumslateblue", [123, 104, 238]),
        ("mediumspringgreen", [0, 250, 154]),
        ("mediumturquoise", [72, 209, 204]),
        ("mediumvioletred", [199, 21, 133]),
        ("midnightblue", [25, 25, 112]),
        ("mintcream", [245, 255, 250]),
        ("mistyrose", [255, 228, 225]),
        ("moccasin", [255, 228, 181]),
        ("navajowhite", [255, 222, 173]),
        ("navy", [0, 0, 128]),
        ("oldlace", [253, 245, 230]),
        ("olive", [128, 128, 0]),
        ("olivedrab", [107, 142, 35]),
        ("orange", [255, 165, 0]),
        ("orangered", [255, 69, 0]),
        ("orchid", [218, 112, 214]),
        ("palegoldenrod", [238, 232, 170]),
        ("palegreen", [152, 251, 152]),
        ("paleturquoise", [175, 238, 238]),
        ("palevioletred", [219, 112, 147]),
        ("papayawhip", [255, 239, 213]),
        ("peachpuff", [255, 218, 185]),
        ("peru", [205, 133, 63]),
        ("pink", [255, 192, 203]),
        ("plum", [221, 160, 221]),
        ("powderblue", [176, 224, 230]),
        ("purple", [128, 0, 128]),
        ("rebeccapurple", [102, 51, 153]),
        ("red", [255, 0, 0]),
        ("rosybrown", [188, 143, 143]),
        ("royalblue", [65, 105, 225]),
        ("saddlebrown", [139, 69, 19]),
        ("salmon", [250, 128, 114]),
        ("sandybrown", [244, 164, 96]),
        ("seagreen", [46, 139, 87]),
        ("seashell", [255, 245, 238]),
        ("sienna", [160, 82, 45]),
        ("silver", [192, 192, 192]),
        ("skyblue", [135, 206, 235]),
        ("slateblue", [106, 90, 205]),
        ("slategray", [112, 128, 144]),
        ("slategrey", [112, 128, 144]),
        ("snow", [255, 250, 250]),
        ("springgreen", [0, 255, 127]),
        ("steelblue", [70, 130, 180]),
        ("tan", [210, 180, 140]),
        ("teal", [0, 128, 128]),
        ("thistle", [216, 191, 216]),
        ("tomato", [255, 99, 71]),
        ("turquoise", [64, 224, 208]),
        ("violet", [238, 130, 238]),
        ("wheat", [245, 222, 179]),
        ("white", [255, 255, 255]),
        ("whitesmoke", [245, 245, 245]),
        ("yellow", [255, 255, 0]),
        ("yellowgreen", [154, 205, 50]),
    ];
    NAMES
        .binary_search_by(|(n, _)| n.cmp(&name))
        .ok()
        .map(|i| NAMES[i].1)
}

/// An affine transform in f64, SVG order `[a, b, c, d, e, f]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tf(pub [f64; 6]);

impl Tf {
    pub const IDENTITY: Tf = Tf([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    pub fn translate(x: f64, y: f64) -> Tf {
        Tf([1.0, 0.0, 0.0, 1.0, x, y])
    }

    pub fn scale(x: f64, y: f64) -> Tf {
        Tf([x, 0.0, 0.0, y, 0.0, 0.0])
    }

    /// `self * other`: `other` applies first.
    pub fn mul(&self, o: &Tf) -> Tf {
        let [a, b, c, d, e, f] = self.0;
        let [oa, ob, oc, od, oe, of] = o.0;
        Tf([
            a * oa + c * ob,
            b * oa + d * ob,
            a * oc + c * od,
            b * oc + d * od,
            a * oe + c * of + e,
            b * oe + d * of + f,
        ])
    }

    pub fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        let [a, b, c, d, e, f] = self.0;
        (a * x + c * y + e, b * x + d * y + f)
    }

    pub fn is_identity(&self) -> bool {
        *self == Tf::IDENTITY
    }

    pub fn det(&self) -> f64 {
        self.0[0] * self.0[3] - self.0[1] * self.0[2]
    }

    /// No rotation or skew.
    pub fn is_axis_aligned(&self) -> bool {
        self.0[1] == 0.0 && self.0[2] == 0.0
    }

    /// The scale along x and y (lengths of the mapped unit vectors).
    pub fn scales(&self) -> (f64, f64) {
        let [a, b, c, d, _, _] = self.0;
        (a.hypot(b), c.hypot(d))
    }

    pub fn to_matrix(self) -> Matrix {
        self.0.map(|v| v as f32)
    }
}

/// A `transform` attribute: a list of transform functions. `None` when malformed (SVG then
/// ignores the attribute... but resvg treats a malformed list as identity up to the error; we
/// return the functions read before the error, matching resvg's svgtypes).
pub fn transform(s: &str) -> Option<Tf> {
    let mut st = Stream::new(s);
    let mut tf = Tf::IDENTITY;
    loop {
        st.skip_comma_spaces();
        if st.at_end() {
            return Some(tf);
        }
        let r = st.rest();
        let name_len = r.iter().take_while(|c| c.is_ascii_alphabetic()).count();
        let name = std::str::from_utf8(&r[..name_len]).ok()?;
        st.pos += name_len;
        st.skip_spaces();
        if !st.eat(b'(') {
            return None;
        }
        let mut args = [0.0f64; 6];
        let mut n = 0;
        loop {
            st.skip_spaces();
            if st.eat(b')') {
                break;
            }
            if n == 6 {
                return None;
            }
            args[n] = st.number()?;
            n += 1;
            st.skip_comma_spaces();
        }
        let t = match (name, n) {
            ("matrix", 6) => Tf(args),
            ("translate", 1) => Tf::translate(args[0], 0.0),
            ("translate", 2) => Tf::translate(args[0], args[1]),
            ("scale", 1) => Tf::scale(args[0], args[0]),
            ("scale", 2) => Tf::scale(args[0], args[1]),
            ("rotate", 1 | 3) => {
                let (s, c) = args[0].to_radians().sin_cos();
                let r = Tf([c, s, -s, c, 0.0, 0.0]);
                if n == 3 {
                    Tf::translate(args[1], args[2])
                        .mul(&r)
                        .mul(&Tf::translate(-args[1], -args[2]))
                } else {
                    r
                }
            }
            ("skewX", 1) => Tf([1.0, 0.0, args[0].to_radians().tan(), 1.0, 0.0, 0.0]),
            ("skewY", 1) => Tf([1.0, args[0].to_radians().tan(), 0.0, 1.0, 0.0, 0.0]),
            _ => return None,
        };
        tf = tf.mul(&t);
    }
}

/// Path data with relative commands, H/V, S/T shorthands and arcs resolved to absolute
/// segments. On an error it returns the segments read so far (SVG 2, "error handling").
pub fn path_data(s: &str) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut st = Stream::new(s);
    // Current point, subpath start, and the last control point (for S and T).
    let (mut cx, mut cy, mut sx, mut sy) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    let mut last_cubic: Option<(f64, f64)> = None;
    let mut last_quad: Option<(f64, f64)> = None;
    let mut cmd: Option<u8> = None;
    let mut first = true;
    loop {
        st.skip_spaces();
        if st.at_end() {
            break;
        }
        let c = st.peek().unwrap_or(0);
        if c.is_ascii_alphabetic() {
            if !b"MmLlHhVvCcSsQqTtAaZz".contains(&c) {
                break;
            }
            st.pos += 1;
            st.skip_spaces();
            cmd = Some(c);
        } else if cmd.is_none() || matches!(cmd, Some(b'Z' | b'z')) {
            break;
        }
        let Some(k) = cmd else { break };
        if first && k != b'M' && k != b'm' {
            break;
        }
        first = false;
        let rel = k.is_ascii_lowercase();
        let (ox, oy) = if rel { (cx, cy) } else { (0.0, 0.0) };
        let ok = (|| -> Option<()> {
            match k.to_ascii_uppercase() {
                b'M' => {
                    st.skip_spaces();
                    let x = st.number()? + ox;
                    st.skip_comma_spaces();
                    let y = st.number()? + oy;
                    out.push(Segment::MoveTo(x as f32, y as f32));
                    (cx, cy, sx, sy) = (x, y, x, y);
                    // Later pairs are implicit line-tos.
                    cmd = Some(if rel { b'l' } else { b'L' });
                    last_cubic = None;
                    last_quad = None;
                }
                b'L' => {
                    let x = st.number()? + ox;
                    st.skip_comma_spaces();
                    let y = st.number()? + oy;
                    out.push(Segment::LineTo(x as f32, y as f32));
                    (cx, cy) = (x, y);
                    last_cubic = None;
                    last_quad = None;
                }
                b'H' => {
                    let x = st.number()? + ox;
                    out.push(Segment::LineTo(x as f32, cy as f32));
                    cx = x;
                    last_cubic = None;
                    last_quad = None;
                }
                b'V' => {
                    let y = st.number()? + oy;
                    out.push(Segment::LineTo(cx as f32, y as f32));
                    cy = y;
                    last_cubic = None;
                    last_quad = None;
                }
                b'C' | b'S' => {
                    let (x1, y1) = if k.eq_ignore_ascii_case(&b'C') {
                        let x1 = st.number()? + ox;
                        st.skip_comma_spaces();
                        let y1 = st.number()? + oy;
                        st.skip_comma_spaces();
                        (x1, y1)
                    } else {
                        match last_cubic {
                            Some((px, py)) => (2.0 * cx - px, 2.0 * cy - py),
                            None => (cx, cy),
                        }
                    };
                    let x2 = st.number()? + ox;
                    st.skip_comma_spaces();
                    let y2 = st.number()? + oy;
                    st.skip_comma_spaces();
                    let x = st.number()? + ox;
                    st.skip_comma_spaces();
                    let y = st.number()? + oy;
                    out.push(Segment::CubicTo(
                        x1 as f32, y1 as f32, x2 as f32, y2 as f32, x as f32, y as f32,
                    ));
                    (cx, cy) = (x, y);
                    last_cubic = Some((x2, y2));
                    last_quad = None;
                }
                b'Q' | b'T' => {
                    let (x1, y1) = if k.eq_ignore_ascii_case(&b'Q') {
                        let x1 = st.number()? + ox;
                        st.skip_comma_spaces();
                        let y1 = st.number()? + oy;
                        st.skip_comma_spaces();
                        (x1, y1)
                    } else {
                        match last_quad {
                            Some((px, py)) => (2.0 * cx - px, 2.0 * cy - py),
                            None => (cx, cy),
                        }
                    };
                    let x = st.number()? + ox;
                    st.skip_comma_spaces();
                    let y = st.number()? + oy;
                    out.push(Segment::QuadTo(x1 as f32, y1 as f32, x as f32, y as f32));
                    (cx, cy) = (x, y);
                    last_quad = Some((x1, y1));
                    last_cubic = None;
                }
                b'A' => {
                    let rx = st.number()?;
                    st.skip_comma_spaces();
                    let ry = st.number()?;
                    st.skip_comma_spaces();
                    let rot = st.number()?;
                    st.skip_comma_spaces();
                    let large = st.flag()?;
                    st.skip_comma_spaces();
                    let sweep = st.flag()?;
                    st.skip_comma_spaces();
                    let x = st.number()? + ox;
                    st.skip_comma_spaces();
                    let y = st.number()? + oy;
                    arc_to(&mut out, (cx, cy), rx, ry, rot, large, sweep, (x, y));
                    (cx, cy) = (x, y);
                    last_cubic = None;
                    last_quad = None;
                }
                b'Z' => {
                    out.push(Segment::Close);
                    (cx, cy) = (sx, sy);
                    last_cubic = None;
                    last_quad = None;
                }
                _ => return None,
            }
            Some(())
        })();
        if ok.is_none() {
            break;
        }
        st.skip_comma_spaces();
    }
    out
}

/// An SVG elliptical arc from `p0` to `p1` as cubic Béziers (SVG 1.1 appendix F.6: endpoint to
/// centre parameterisation, then at most 90 degrees per cubic).
#[allow(clippy::too_many_arguments)]
pub fn arc_to(
    out: &mut Vec<Segment>,
    p0: (f64, f64),
    rx: f64,
    ry: f64,
    rot_deg: f64,
    large: bool,
    sweep: bool,
    p1: (f64, f64),
) {
    let (x0, y0) = p0;
    let (x1, y1) = p1;
    if x0 == x1 && y0 == y1 {
        return;
    }
    let (mut rx, mut ry) = (rx.abs(), ry.abs());
    if rx == 0.0 || ry == 0.0 {
        out.push(Segment::LineTo(x1 as f32, y1 as f32));
        return;
    }
    let (sin, cos) = rot_deg.to_radians().sin_cos();
    let dx2 = (x0 - x1) / 2.0;
    let dy2 = (y0 - y1) / 2.0;
    let x1p = cos * dx2 + sin * dy2;
    let y1p = -sin * dx2 + cos * dy2;
    let lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if lambda > 1.0 {
        let s = lambda.sqrt();
        rx *= s;
        ry *= s;
    }
    let num = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p;
    let den = rx * rx * y1p * y1p + ry * ry * x1p * x1p;
    let mut coef = if den == 0.0 {
        0.0
    } else {
        (num / den).max(0.0).sqrt()
    };
    if large == sweep {
        coef = -coef;
    }
    let cxp = coef * rx * y1p / ry;
    let cyp = -coef * ry * x1p / rx;
    let cx = cos * cxp - sin * cyp + (x0 + x1) / 2.0;
    let cy = sin * cxp + cos * cyp + (y0 + y1) / 2.0;
    let angle = |ux: f64, uy: f64, vx: f64, vy: f64| {
        let a = (ux * vy - uy * vx).atan2(ux * vx + uy * vy);
        if a.is_finite() { a } else { 0.0 }
    };
    let ux = (x1p - cxp) / rx;
    let uy = (y1p - cyp) / ry;
    let vx = (-x1p - cxp) / rx;
    let vy = (-y1p - cyp) / ry;
    let theta1 = angle(1.0, 0.0, ux, uy);
    let mut dtheta = angle(ux, uy, vx, vy);
    if !sweep && dtheta > 0.0 {
        dtheta -= std::f64::consts::TAU;
    } else if sweep && dtheta < 0.0 {
        dtheta += std::f64::consts::TAU;
    }
    let n = (dtheta.abs() / std::f64::consts::FRAC_PI_2 - 1e-7)
        .ceil()
        .max(1.0) as usize;
    let step = dtheta / n as f64;
    let k = 4.0 / 3.0 * (step / 4.0).tan();
    let point = |t: f64| {
        let (st, ct) = t.sin_cos();
        let (ex, ey) = (rx * ct, ry * st);
        (cos * ex - sin * ey + cx, sin * ex + cos * ey + cy)
    };
    let deriv = |t: f64| {
        let (st, ct) = t.sin_cos();
        let (ex, ey) = (-rx * st, ry * ct);
        (cos * ex - sin * ey, sin * ex + cos * ey)
    };
    let mut t = theta1;
    for i in 0..n {
        let t2 = t + step;
        let (ax, ay) = point(t);
        let (dax, day) = deriv(t);
        let (bx, by) = if i + 1 == n { (x1, y1) } else { point(t2) };
        let (dbx, dby) = deriv(t2);
        out.push(Segment::CubicTo(
            (ax + k * dax) as f32,
            (ay + k * day) as f32,
            (bx - k * dbx) as f32,
            (by - k * dby) as f32,
            bx as f32,
            by as f32,
        ));
        t = t2;
    }
}

/// A `points` list: pairs of numbers. An odd trailing number is dropped.
pub fn points(s: &str) -> Vec<(f64, f64)> {
    let mut st = Stream::new(s);
    let mut out = Vec::new();
    loop {
        st.skip_comma_spaces();
        let Some(x) = st.number() else { break };
        st.skip_comma_spaces();
        let Some(y) = st.number() else { break };
        out.push((x, y));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_lengths() {
        assert_eq!(number(" 1.5e2 "), Some(150.0));
        for t in [
            "0.1",
            "-0.007",
            "123.456",
            "1e-7",
            "3.14159265358979",
            "1234567890.12345",
            "7e22",
            "0.000000000000000000000000001",
            "12345678901234567890",
        ] {
            assert_eq!(number(t), t.parse::<f64>().ok(), "{t}");
        }
        assert_eq!(number(".5"), Some(0.5));
        assert_eq!(number("-3."), Some(-3.0));
        assert_eq!(number("1x"), None);
        assert_eq!(length("2em"), Some(Length::new(2.0, Unit::Em)));
        assert_eq!(length("50%"), Some(Length::new(50.0, Unit::Percent)));
        assert_eq!(length("1e1mm"), Some(Length::new(10.0, Unit::Mm)));
        assert_eq!(number_list("1,2 3"), Some(vec![1.0, 2.0, 3.0]));
    }

    #[test]
    fn colors() {
        assert_eq!(color("#0f0"), Some([0.0, 1.0, 0.0, 1.0]));
        assert_eq!(color("#00800080").map(|c| c[3]), Some(128.0 / 255.0));
        assert_eq!(color("green"), Some([0.0, 128.0 / 255.0, 0.0, 1.0]));
        assert_eq!(color("RGB(0%, 100%, 0%)"), Some([0.0, 1.0, 0.0, 1.0]));
        assert_eq!(color("rgba(0,0,255,0.5)"), Some([0.0, 0.0, 1.0, 0.5]));
        assert_eq!(
            color("hsl(120, 100%, 25%)"),
            Some([0.0, 128.0 / 255.0, 0.0, 1.0])
        );
        assert_eq!(color("nope"), None);
        assert_eq!(color("rgba(0, 127, 0, 50%)"), None);
        assert_eq!(color("rgba(0%, 50%, 0%, 0.5)").map(|c| c[3]), Some(0.5));
        assert_eq!(color("rgb(0, 50%, 0)"), None);
        assert_eq!(color("#12"), None);
    }

    #[test]
    fn transforms() {
        let t = transform("translate(10 20) scale(2)").unwrap();
        assert_eq!(t.apply(1.0, 1.0), (12.0, 22.0));
        let r = transform("rotate(90 10 10)").unwrap();
        let (x, y) = r.apply(20.0, 10.0);
        assert!((x - 10.0).abs() < 1e-9 && (y - 20.0).abs() < 1e-9);
        assert_eq!(transform("bad(1)"), None);
        assert_eq!(transform(""), Some(Tf::IDENTITY));
    }

    #[test]
    fn path_grammar() {
        assert_eq!(path_data("M 1 2 L 3 4").len(), 2);
        let p = path_data("m10 10 20 0 v10 h-20 z M0,0 C1 1 2 2 3 3 s4 4 5 5 Q1 1 2 2 t3 3");
        assert_eq!(p[0], Segment::MoveTo(10.0, 10.0));
        assert_eq!(p[1], Segment::LineTo(30.0, 10.0));
        assert_eq!(p[2], Segment::LineTo(30.0, 20.0));
        assert_eq!(p[3], Segment::LineTo(10.0, 20.0));
        assert_eq!(p[4], Segment::Close);
        assert_eq!(p[7], Segment::CubicTo(4.0, 4.0, 7.0, 7.0, 8.0, 8.0));
        assert_eq!(p[9], Segment::QuadTo(3.0, 3.0, 5.0, 5.0));
        // Compact flags and an error that keeps the valid prefix.
        let a = path_data("M0 0a10 10 0 1110 0 L x");
        assert_eq!(a[0], Segment::MoveTo(0.0, 0.0));
        assert!(
            matches!(a.last(), Some(Segment::CubicTo(_, _, _, _, x, y)) if *x == 10.0 && *y == 0.0)
        );
        assert!(path_data("L10 10").is_empty());
    }

    #[test]
    fn arc_reaches_end_and_stays_on_circle() {
        let mut out = vec![];
        arc_to(
            &mut out,
            (0.0, 0.0),
            5.0,
            5.0,
            0.0,
            false,
            true,
            (10.0, 0.0),
        );
        assert_eq!(out.len(), 2);
        let Segment::CubicTo(_, _, _, _, x, y) = out[0] else {
            panic!()
        };
        assert!((x - 5.0).abs() < 1e-4 && (y.abs() - 5.0).abs() < 1e-4);
    }

    #[test]
    fn point_lists() {
        assert_eq!(points("1,2 3 4 5"), vec![(1.0, 2.0), (3.0, 4.0)]);
    }
}
