//! Seedwall's nebula generator (`src/generators/nebula.ts`, branch pigment-nebula), ported so the
//! scene is built in Rust instead of through JS canvas calls.
//!
//! [`build`] writes the same command buffer as Seedwall's `draw` through `PigmentCanvas`
//! (`packages/render/src/pigment-canvas.ts`), byte for byte: the same params, presets and seeded
//! rng calls in the same order, the same arithmetic in the same order, the canvas's resolution of
//! each call (rounding by `q`, colours as channel / 255, box units into the gradient transform,
//! the star `d` strings parsed back to numbers, externals in output pixels), and V8's maths
//! ([`jsmath`]). `packages/render/test/nebula.test.ts` checks it against Seedwall's own draw.
//!
//! The bytes are written here directly ([`W`]), in the layout of `docs/command-buffer.md` that
//! `SceneBuilder` and the TypeScript writer share, for the few ops the nebula uses: smaller code
//! in the WASM build than the general builder.
//!
//! Params come as text, `key NUL value NUL key NUL value ...`: a value is `b:true` / `b:false`
//! for a toggle; `n:` and the 16 hex digits of an f64's bits, or `d:` and a short decimal, for a
//! number; `s:` and the string for the rest, with `\` and NUL escaped as `\\` and `\0`. Every key
//! and value is checked: an unknown key, a value of the wrong kind, a number out of the schema's
//! range or not finite, a colour that is not `#rgb` / `#rrggbb`, an unknown option or a text over
//! its length (in UTF-16 units, as JavaScript counts) is an error.

pub mod jsmath;

mod fonts;
pub mod text;

use crate::rng::Rng;
use jsmath::{cos, hypot, pow, q, qf, qs, round, sin};
use std::f64::consts::PI;
use text::{Box, Font, TextParams, utf16_len};

// ---------- params ----------

/// What a param holds, and its check.
#[derive(Clone, Copy)]
enum Kind {
    Colour,
    /// min, max, and the range as the error message writes it.
    Num(f64, f64, &'static str),
    Toggle,
    /// Longest, in UTF-16 units.
    Text(usize),
    Pick(&'static [&'static str]),
}

const SHAPES: [&str; 3] = ["cloud", "band", "drift"];
const POSITIONS: [&str; 7] = [
    "center",
    "upper",
    "lower",
    "top-left",
    "top-right",
    "bottom-left",
    "bottom-right",
];
const SAFE_AREAS: [&str; 3] = ["off", "clock", "clock-bottom"];

/// Seedwall's nebula schema, in its order. `Params` holds one value per entry.
static SCHEMA: [(&str, Kind); 23] = [
    ("bg", Kind::Colour),
    ("c1", Kind::Colour),
    ("c2", Kind::Colour),
    ("c3", Kind::Colour),
    ("star", Kind::Colour),
    ("shape", Kind::Pick(&SHAPES)),
    ("clouds", Kind::Num(0.0, 1.0, "0 to 1")),
    ("scale", Kind::Num(0.5, 2.5, "0.5 to 2.5")),
    ("dust", Kind::Toggle),
    ("core", Kind::Toggle),
    ("stars", Kind::Num(0.0, 3.0, "0 to 3")),
    ("grain", Kind::Num(0.0, 0.3, "0 to 0.3")),
    ("seed", Kind::Num(f64::MIN, f64::MAX, "any")),
    ("background.trueBlack", Kind::Toggle),
    ("text.none", Kind::Toggle),
    ("text.line1", Kind::Text(80)),
    ("text.line2", Kind::Text(80)),
    ("text.paragraph", Kind::Text(400)),
    ("text.position", Kind::Pick(&POSITIONS)),
    ("text.font", Kind::Pick(&Font::NAMES)),
    ("text.size", Kind::Num(1.5, 16.0, "1.5 to 16")),
    ("text.color", Kind::Colour),
    ("text.safeArea", Kind::Pick(&SAFE_AREAS)),
];

// Indices into SCHEMA.
const BG: usize = 0;
const C1: usize = 1;
const C2: usize = 2;
const C3: usize = 3;
const STAR: usize = 4;
const SHAPE: usize = 5;
const CLOUDS: usize = 6;
const SCALE: usize = 7;
const DUST: usize = 8;
const CORE: usize = 9;
const STARS: usize = 10;
const GRAIN: usize = 11;
const SEED: usize = 12;
const TRUE_BLACK: usize = 13;
const TEXT_NONE: usize = 14;
const LINE1: usize = 15;
const LINE2: usize = 16;
const PARAGRAPH: usize = 17;
const POSITION: usize = 18;
const FONT: usize = 19;
const TEXT_SIZE: usize = 20;
const TEXT_COLOR: usize = 21;
const SAFE_AREA: usize = 22;

/// The schema defaults (Seedwall's `params`, with the nebula's text overrides).
const DEFAULTS: &str = "bg\0s:#06040f\0c1\0s:#6a2bd9\0c2\0s:#e0459b\0c3\0s:#3f8cff\0star\0s:#fff4e8\0\
shape\0s:cloud\0clouds\0d:0.7\0scale\0d:1\0dust\0b:true\0core\0b:true\0stars\0d:1\0grain\0d:0.04\0\
seed\0d:7\0background.trueBlack\0b:false\0text.none\0b:true\0text.line1\0s:Look *further*.\0\
text.line2\0s:\0text.paragraph\0s:\0text.position\0s:lower\0text.font\0s:display\0text.size\0d:7\0\
text.color\0s:#f4ecff\0text.safeArea\0s:off";

/// The preset ids, in Seedwall's order.
pub const PRESETS: [&str; 5] = ["violet", "veil", "ember", "milky-way", "oled-quote"];

/// Each preset's params, over the defaults (Seedwall's `presets`).
const PRESET_PARAMS: [&str; 5] = [
    "",
    "bg\0s:#020a0f\0c1\0s:#0f8f9c\0c2\0s:#5fe0c8\0c3\0s:#2a5bd7\0star\0s:#e8f6ff\0shape\0s:drift\0\
clouds\0d:0.75\0scale\0d:1.3\0core\0b:false\0seed\0d:19",
    "bg\0s:#0a0503\0c1\0s:#c2401c\0c2\0s:#f29a3a\0c3\0s:#7a1f3d\0star\0s:#fff1dc\0clouds\0d:0.8\0\
scale\0d:0.9\0seed\0d:4",
    "bg\0s:#04050b\0c1\0s:#6d5a7e\0c2\0s:#d9b48c\0c3\0s:#3e5c8f\0star\0s:#ffffff\0shape\0s:band\0\
clouds\0d:0.55\0scale\0d:1.1\0stars\0d:2.2\0core\0b:false\0seed\0d:12",
    "c1\0s:#3d2bd9\0c2\0s:#ff4fa3\0c3\0s:#1fb6ff\0shape\0s:drift\0clouds\0d:0.6\0stars\0d:1.4\0\
seed\0d:23\0background.trueBlack\0b:true\0text.none\0b:false",
];

/// A param's value.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Bool(bool),
    Num(f64),
    Str(String),
}

/// Every param of the nebula, resolved (defaults, then a preset, then overrides), in SCHEMA order.
#[derive(Debug, Clone, PartialEq)]
pub struct Params(Vec<Value>);

impl Default for Params {
    fn default() -> Self {
        let mut p = Params(vec![Value::Bool(false); SCHEMA.len()]);
        // Valid (`tests::params_resolve_and_check`); not unwrapped, which would bring Debug
        // formatting (and its Unicode tables) into the WASM build.
        let _ = p.apply(DEFAULTS);
        p
    }
}

fn err(key: &str, what: &str) -> String {
    let mut s = String::from("nebula: ");
    s.push_str(key);
    s.push(' ');
    s.push_str(what);
    s
}

impl Params {
    /// Defaults, then preset `id`'s params.
    pub fn preset(id: &str) -> Result<Params, String> {
        let i = PRESETS.iter().position(|&p| p == id).ok_or_else(|| {
            err(
                "preset",
                "must be violet, veil, ember, milky-way or oled-quote",
            )
        })?;
        let mut p = Params::default();
        p.apply(PRESET_PARAMS[i])?;
        Ok(p)
    }

    /// Applies params in the text form (see the module docs) over `self`.
    pub fn apply(&mut self, wire: &str) -> Result<(), String> {
        if wire.is_empty() {
            return Ok(());
        }
        let mut parts = wire.split('\0');
        while let Some(key) = parts.next() {
            let raw = parts
                .next()
                .ok_or_else(|| err("params", "must be key/value pairs"))?;
            let i = SCHEMA
                .iter()
                .position(|(k, _)| *k == key)
                .ok_or_else(|| err(key, "is not a nebula param"))?;
            let (tag, v) = raw
                .split_at_checked(2)
                .ok_or_else(|| err(key, "has a malformed value"))?;
            let value = match (tag, SCHEMA[i].1) {
                ("b:", Kind::Toggle) => Value::Bool(match v {
                    "true" => true,
                    "false" => false,
                    _ => return Err(err(key, "has a malformed value")),
                }),
                ("n:" | "d:", Kind::Num(min, max, range)) => {
                    let x = if tag == "n:" {
                        from_bits(v)
                    } else {
                        decimal(v)
                    };
                    let x = x.ok_or_else(|| err(key, "has a malformed number"))?;
                    if !(x.is_finite() && x >= min && x <= max) {
                        let mut e = err(key, "must be a finite number");
                        if range != "any" {
                            e.push_str(", ");
                            e.push_str(range);
                        }
                        return Err(e);
                    }
                    Value::Num(x)
                }
                ("s:", kind) => {
                    let s = unescape(v).ok_or_else(|| err(key, "has a bad escape"))?;
                    match kind {
                        Kind::Colour if !is_colour(&s) => {
                            return Err(err(key, "must be \"#rgb\" or \"#rrggbb\""));
                        }
                        Kind::Text(max) if utf16_len(&s) > max => {
                            return Err(err(key, "is too long"));
                        }
                        Kind::Pick(opts) if !opts.contains(&s.as_str()) => {
                            let mut e = err(key, "must be one of ");
                            e.push_str(&opts.join(", "));
                            return Err(e);
                        }
                        Kind::Colour | Kind::Text(_) | Kind::Pick(_) => {}
                        _ => return Err(err(key, "has a value of the wrong kind")),
                    }
                    Value::Str(s)
                }
                _ => return Err(err(key, "has a value of the wrong kind")),
            };
            self.0[i] = value;
        }
        Ok(())
    }

    fn num(&self, i: usize) -> f64 {
        match self.0[i] {
            Value::Num(x) => x,
            _ => 0.0,
        }
    }

    fn flag(&self, i: usize) -> bool {
        matches!(self.0[i], Value::Bool(true))
    }

    fn str(&self, i: usize) -> &str {
        match &self.0[i] {
            Value::Str(s) => s,
            _ => "",
        }
    }

    /// The value of `key` (for checks), None for an unknown key.
    pub fn get(&self, key: &str) -> Option<&Value> {
        SCHEMA
            .iter()
            .position(|(k, _)| *k == key)
            .map(|i| &self.0[i])
    }
}

/// 16 hex digits: an f64's bits.
fn from_bits(v: &str) -> Option<f64> {
    if v.len() != 16 {
        return None;
    }
    u64::from_str_radix(v, 16).ok().map(f64::from_bits)
}

/// A short decimal (`-`, digits, `.`, digits; at most 15 digits): k / 10^d, which is the double
/// nearest the decimal, as JavaScript reads it.
fn decimal(v: &str) -> Option<f64> {
    let (neg, v) = match v.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, v),
    };
    let (int, frac) = v.split_once('.').unwrap_or((v, ""));
    if int.is_empty()
        || int.len() + frac.len() > 15
        || !(int.bytes().chain(frac.bytes())).all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let k = int
        .bytes()
        .chain(frac.bytes())
        .fold(0u64, |k, c| k * 10 + (c - b'0') as u64);
    let x = k as f64 / 10f64.powi(frac.len() as i32);
    Some(if neg { -x } else { x })
}

fn unescape(s: &str) -> Option<String> {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next()? {
            '\\' => out.push('\\'),
            '0' => out.push('\0'),
            _ => return None,
        }
    }
    Some(out)
}

// ---------- colours ----------

/// `"#rgb"` or `"#rrggbb"`, any case: the colours PigmentCanvas takes.
fn is_colour(s: &str) -> bool {
    let b = s.as_bytes();
    (b.len() == 4 || b.len() == 7) && b[0] == b'#' && b[1..].iter().all(u8::is_ascii_hexdigit)
}

/// A checked colour's channels (`hexToRgb` and `parseRgb` agree on every checked colour).
fn rgb(s: &str) -> [u8; 3] {
    let b = s.as_bytes();
    let d = |i: usize| {
        (b.get(i).copied().unwrap_or(b'0') as char)
            .to_digit(16)
            .unwrap_or(0) as u8
    };
    if b.len() == 4 {
        [d(1) * 17, d(2) * 17, d(3) * 17]
    } else {
        [d(1) * 16 + d(2), d(3) * 16 + d(4), d(5) * 16 + d(6)]
    }
}

/// `rgbToHex`: each channel rounded, clamped, two lowercase hex digits.
fn rgb_to_hex(c: [f64; 3]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::from("#");
    for v in c {
        let c = round(v.clamp(0.0, 255.0)) as u8;
        out.push(HEX[(c >> 4) as usize] as char);
        out.push(HEX[(c & 15) as usize] as char);
    }
    out
}

/// `mix(a, b, t)`, as channels (what every caller uses of it).
fn mix(a: &str, b: &str, t: f64) -> [u8; 3] {
    rgb(&mix_hex(a, b, t))
}

fn mix_hex(a: &str, b: &str, t: f64) -> String {
    let (x, y) = (rgb(a), rgb(b));
    rgb_to_hex([0, 1, 2].map(|i| x[i] as f64 + (y[i] as f64 - x[i] as f64) * t))
}

/// `luminance(hex)` (WCAG).
fn luminance(hex: &str) -> f64 {
    let c = rgb(hex);
    let ch = |v: u8| {
        let s = v as f64 / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            pow((s + 0.055) / 1.055, 2.4)
        }
    };
    0.2126 * ch(c[0]) + 0.7152 * ch(c[1]) + 0.0722 * ch(c[2])
}

fn contrast_on_black(hex: &str) -> f64 {
    (luminance(hex) + 0.05) / 0.05
}

/// `liftForBlack(hex, min)`.
fn lift_for_black(hex: &str, min: f64) -> String {
    if contrast_on_black(hex) >= min {
        return hex.to_string();
    }
    let c = rgb(hex);
    let (r, g, b) = (
        c[0] as f64 / 255.0,
        c[1] as f64 / 255.0,
        c[2] as f64 / 255.0,
    );
    let max = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let l = (max + mn) / 2.0;
    let (h, s) = if max == mn {
        (0.0, 0.0)
    } else {
        let d = max - mn;
        let s = if l > 0.5 {
            d / (2.0 - max - mn)
        } else {
            d / (max + mn)
        };
        let h = if max == r {
            (g - b) / d + if g < b { 6.0 } else { 0.0 }
        } else if max == g {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        };
        (h / 6.0, s)
    };
    let mut big_l = l.max(1.0 - l);
    let mut out = hsl_to_hex(h, s, big_l);
    while contrast_on_black(&out) < min && big_l < 1.0 {
        big_l = (big_l + 0.02).min(1.0);
        out = hsl_to_hex(h, s, big_l);
    }
    out
}

fn hsl_to_hex(h: f64, s: f64, l: f64) -> String {
    if s == 0.0 {
        return rgb_to_hex([l * 255.0; 3]);
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let ch = |t: f64| {
        let x = if t < 0.0 {
            t + 1.0
        } else if t > 1.0 {
            t - 1.0
        } else {
            t
        };
        if x < 1.0 / 6.0 {
            p + (q - p) * 6.0 * x
        } else if x < 1.0 / 2.0 {
            q
        } else if x < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - x) * 6.0
        } else {
            p
        }
    };
    rgb_to_hex([
        ch(h + 1.0 / 3.0) * 255.0,
        ch(h) * 255.0,
        ch(h - 1.0 / 3.0) * 255.0,
    ])
}

/// `Math.min` / `Math.max` (-0 below +0; no NaN reaches them here).
fn js_min(a: f64, b: f64) -> f64 {
    if a < b || (a == b && a.is_sign_negative()) {
        a
    } else {
        b
    }
}

fn js_max(a: f64, b: f64) -> f64 {
    if a > b || (a == b && a.is_sign_positive()) {
        a
    } else {
        b
    }
}

// ---------- the command buffer ----------

const WHITE: [u8; 3] = [255; 3];

/// A gas layer: source, alpha channel, colour, gain, cut, blur (in u), opacity.
type Layer = (u32, usize, [u8; 3], f64, f64, f64, f64);

/// A gradient stop as the contract takes it: offset, colour, opacity (1 when not given).
type GStop = (f64, [u8; 3], f64);

/// The command buffer writer: PigmentCanvas's resolution of each call the nebula makes, in the
/// bytes `CommandWriter` writes for it.
struct W(Vec<u8>);

impl W {
    // The writes are not inlined: a few thousand calls per scene cost little, and inlined they
    // made the WASM build tens of KB bigger.
    #[inline(never)]
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }

    #[inline(never)]
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    /// A number as the writer stores it: f32.
    #[inline(never)]
    fn f(&mut self, v: f64) {
        self.0.extend_from_slice(&(v as f32).to_le_bytes());
    }

    /// Numbers through `q` (Seedwall's 2 decimals), as f32.
    fn qs(&mut self, vs: &[f64]) {
        for &v in vs {
            self.f(q(v));
        }
    }

    /// A colour: channel / 255 and the alpha.
    fn rgba(&mut self, c: [u8; 3], alpha: f64) {
        for v in c {
            self.f(v as f64 / 255.0);
        }
        self.f(alpha);
    }

    fn matrix(&mut self, m: Option<&[f64; 6]>) {
        match m {
            None => self.u8(0),
            Some(m) => {
                self.u8(1);
                for &v in m {
                    self.f(v);
                }
            }
        }
    }

    /// `fill(rect | ellipse, solid)`: shape kind 1 (x, y, w, h, rx) or 2 (cx, cy, rx, ry), rounded;
    /// a solid paint with `alpha` (its opacities, resolved); opacity 1; `transform` in full.
    #[inline(never)]
    fn solid(
        &mut self,
        kind: u8,
        shape: &[f64],
        c: [u8; 3],
        alpha: f64,
        transform: Option<&[f64; 6]>,
    ) {
        self.u8(10);
        self.u8(kind);
        self.qs(shape);
        self.u8(1);
        self.rgba(c, alpha);
        self.f(1.0);
        self.matrix(transform);
    }

    /// `fill(shape, radial box gradient, { opacity, transform })`: the gradient's box is the
    /// rounded shape's bounds, `[x, y, w, h]`.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn radial(
        &mut self,
        kind: u8,
        shape: &[f64],
        bounds: [f64; 4],
        (cx, cy, r): (f64, f64, f64),
        stops: &[GStop],
        opacity: f64,
        transform: Option<&[f64; 6]>,
    ) {
        self.u8(10);
        self.u8(kind);
        self.qs(shape);
        self.u8(3);
        self.qs(&[cx, cy, r, cx, cy]);
        self.u8(0);
        // multiply([w, 0, 0, h, x, y], identity), as pigment-canvas.ts computes it.
        let [x, y, w, h] = bounds;
        let (a, b, c, d, e, f) = (w, 0.0, 0.0, h, x, y);
        self.matrix(Some(&[
            a * 1.0 + c * 0.0,
            b * 1.0 + d * 0.0,
            a * 0.0 + c * 1.0,
            b * 0.0 + d * 1.0,
            a * 0.0 + c * 0.0 + e,
            b * 0.0 + d * 0.0 + f,
        ]));
        self.u32(stops.len() as u32);
        for &(o, c, a) in stops {
            self.f(q(o));
            self.rgba(c, q(a));
        }
        self.f(q(opacity));
        self.matrix(transform);
    }

    /// `fill(ellipse, radial box gradient, ...)`.
    fn radial_ellipse(
        &mut self,
        [cx, cy, rx, ry]: [f64; 4],
        g: (f64, f64, f64),
        stops: &[GStop],
        opacity: f64,
        transform: Option<&[f64; 6]>,
    ) {
        let (cx, cy, rx, ry) = (q(cx), q(cy), q(rx), q(ry));
        self.radial(
            2,
            &[cx, cy, rx, ry],
            [cx - rx, cy - ry, 2.0 * rx, 2.0 * ry],
            g,
            stops,
            opacity,
            transform,
        );
    }

    /// `group(...)`: opacity, region, no transform, blur, no colour matrix, colour space (0 sRGB,
    /// 1 linear), whether a mask follows.
    fn group(&mut self, opacity: f64, region: Option<&[f64; 4]>, blur: f64, space: u8, mask: bool) {
        self.u8(1);
        self.f(q(opacity));
        match region {
            None => self.u8(0),
            Some(r) => {
                self.u8(1);
                self.qs(r);
            }
        }
        self.u8(0);
        self.f(q(blur));
        self.u8(0);
        self.u8(space);
        self.u8(mask as u8);
    }

    /// A noise source: kind (0 turbulence, 1 fractalNoise), frequency (rounded to 6 decimals),
    /// octaves, seed, stitch.
    fn source(&mut self, kind: u8, f: f64, octaves: u32, seed: f64, stitch: bool) {
        self.u8(kind);
        self.f(qf(f));
        self.f(qf(f));
        self.u32(octaves);
        self.0.extend_from_slice(&(seed as i32).to_le_bytes());
        self.u8(stitch as u8);
    }
}

// ---------- the scene ----------

/// The scene and its output window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    /// The scene size the generator lays out in (Seedwall's `size`).
    pub width: u32,
    pub height: u32,
    /// The output image: `out_w` x `out_h` pixels whose (0, 0) is scene point (`view_x`, `view_y`).
    pub out_w: u32,
    pub out_h: u32,
    pub view_x: f64,
    pub view_y: f64,
}

impl Frame {
    /// The whole scene.
    pub fn full(width: u32, height: u32) -> Frame {
        Frame {
            width,
            height,
            out_w: width,
            out_h: height,
            view_x: 0.0,
            view_y: 0.0,
        }
    }
}

/// Host-drawn content of a scene: the text's SVG markup and its bounds in output pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct ExternalRequest {
    pub svg_markup: String,
    /// `[x, y, w, h]`, integers, inside the output image.
    pub bounds: [u32; 4],
}

/// A built scene: the command buffer and its externals, in slot order.
#[derive(Debug, Clone, PartialEq)]
pub struct Scene {
    pub cmds: Vec<u8>,
    pub externals: Vec<ExternalRequest>,
}

/// One blob of the nebula's body: centre, radii, rotation.
struct Blob {
    e: [f64; 4],
    m: [f64; 6],
}

/// SVG's `rotate(deg cx cy)` as a matrix (`rotateAbout`).
fn rotate_about(deg: f64, cx: f64, cy: f64) -> [f64; 6] {
    let t = (deg * PI) / 180.0;
    let (c, s) = (cos(t), sin(t));
    [c, s, -s, c, cx - c * cx + s * cy, cy - s * cx - c * cy]
}

/// The rng's next number (not inlined: the generator calls it from many places).
#[inline(never)]
fn next(rng: &mut Rng) -> f64 {
    rng.next()
}

/// `range(rng, min, max)`.
#[inline(never)]
fn range(rng: &mut Rng, min: f64, max: f64) -> f64 {
    min + next(rng) * (max - min)
}

/// The most a scene may draw, counting 5 per gas blob (two commands of about 250 bytes in all)
/// and 1 per star or dust grain (about 40 bytes). At the limit the commands are about 10 MB, so
/// the build and the render fit a 128 MB isolate. A 1:1 scene costs about 3000 at the most stars;
/// a 66:1 strip at 3x stars about 200 000.
pub const MAX_COST: u32 = 200_000;

#[inline(never)]
fn too_many(blobs: f64, stars: f64) -> String {
    let mut e = err("scene", "would draw ");
    // Whole numbers: n() writes them as they are.
    text::push_n(&mut e, blobs);
    e.push_str(" gas blobs and ");
    text::push_n(&mut e, stars);
    e.push_str(" stars, over the limit (5 per blob plus 1 per star, at most 200000): use a less extreme aspect ratio, fewer stars or larger clouds");
    e
}

/// `Math.floor(seed) >>> 0`: the rng's state.
fn rng_for(seed: f64) -> Rng {
    Rng::new(seed.floor().rem_euclid(4_294_967_296.0))
}

/// Builds the nebula `p` for `frame`: the command buffer Seedwall's `draw` writes through
/// `PigmentCanvas`, and the text external (when the text is on).
pub fn build(p: &Params, frame: Frame) -> Result<Scene, String> {
    for v in [frame.width, frame.height, frame.out_w, frame.out_h] {
        if !(1..=crate::cmd::MAX_SIZE).contains(&v) {
            return Err(err("size", "must be an integer 1 to 8192"));
        }
    }
    if !frame.view_x.is_finite() || !frame.view_y.is_finite() {
        return Err(err("crop", "x and y must be finite"));
    }
    let (w, h) = (frame.width as f64, frame.height as f64);
    let mut rng = rng_for(p.num(SEED));
    let u = w.min(h) / 100.0;
    let black = p.flag(TRUE_BLACK);
    let bg = if black { "#000000" } else { p.str(BG) };
    let grain = if black { 0.0 } else { p.num(GRAIN) };
    let shape = p.str(SHAPE);
    let (band, drift) = (shape == "band", shape == "drift");
    let lifted;
    let text_color = if black {
        lifted = lift_for_black(p.str(TEXT_COLOR), 4.5);
        lifted.as_str()
    } else {
        p.str(TEXT_COLOR)
    };
    let text = text::layout(
        &TextParams {
            none: p.flag(TEXT_NONE),
            line1: p.str(LINE1),
            line2: p.str(LINE2),
            paragraph: p.str(PARAGRAPH),
            position: p.str(POSITION),
            font: Font::parse(p.str(FONT)).unwrap_or(Font::Serif),
            size: p.num(TEXT_SIZE),
            color: text_color,
            safe_area: p.str(SAFE_AREA),
        },
        w,
        h,
    );
    let zones = &text.zones;

    // The body: blobs along a path following the long side.
    let landscape = w >= h;
    let along =
        |t: f64, a: [f64; 2], b: [f64; 2]| [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
    let (a, b): ([f64; 2], [f64; 2]);
    if band {
        let tilt = range(&mut rng, -0.25, 0.25);
        if landscape {
            a = [-0.1 * w, h * (0.5 + tilt)];
            b = [1.1 * w, h * (0.5 - tilt)];
        } else {
            a = [w * (0.5 + tilt), -0.1 * h];
            b = [w * (0.5 - tilt), 1.1 * h];
        }
    } else if drift {
        let flip = next(&mut rng) < 0.5;
        a = [
            if flip { 1.05 * w } else { -0.05 * w },
            range(&mut rng, -0.05, 0.25) * h,
        ];
        let bx = w * range(&mut rng, 0.4, 0.6);
        b = [bx, h * range(&mut rng, 0.55, 0.75)];
    } else {
        let cx = w * range(&mut rng, 0.38, 0.62);
        let cy = h * range(&mut rng, 0.38, 0.6);
        let ang = (if landscape { 0.0 } else { PI / 2.0 }) + range(&mut rng, -0.6, 0.6);
        let len = 0.28 * w.max(h);
        a = [cx - cos(ang) * len, cy - sin(ang) * len];
        b = [cx + cos(ang) * len, cy + sin(ang) * len];
    }
    let length = hypot(b[0] - a[0], b[1] - a[1]);
    let size_u = 30.0 * p.num(SCALE);
    let count = js_max(6.0, (length / (size_u * u * 0.45)).ceil());
    // The star and dust counts grow with the aspect ratio (the area in units of the short side):
    // 8192 x 1 with 3x stars would be 24 million shapes. Refused before anything big is made.
    let area_u = (w / u) * (h / u);
    let n_stars = round(area_u * 0.03 * p.num(STARS));
    let n_dust = round(area_u * 0.07 * p.num(STARS));
    if 5.0 * count + n_stars + n_dust > MAX_COST as f64 {
        return Err(too_many(count, n_stars + n_dust));
    }
    let bend = if band {
        0.0
    } else {
        range(&mut rng, -0.12, 0.12) * length
    };
    // `length || 1`
    let len1 = if length == 0.0 || length.is_nan() {
        1.0
    } else {
        length
    };
    let nx = -(b[1] - a[1]) / len1;
    let ny = (b[0] - a[0]) / len1;
    let (mut x0b, mut y0b, mut x1b, mut y1b) = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    let mut blobs = Vec::new();
    let mut i = 0.0;
    while i < count {
        let t = if count == 1.0 { 0.5 } else { i / (count - 1.0) };
        let [x0, y0] = along(t, a, b);
        let off = sin(t * PI) * bend + range(&mut rng, -0.7, 0.7) * size_u * u;
        let x = x0 + nx * off;
        let y = y0 + ny * off;
        let fullness = if band { 1.0 } else { 0.55 + 0.45 * sin(t * PI) };
        let r = size_u * u * range(&mut rng, 0.45, 1.2) * fullness;
        let rx = r * range(&mut rng, 1.0, 1.6);
        x0b = js_min(x0b, x - rx);
        y0b = js_min(y0b, y - rx);
        x1b = js_max(x1b, x + rx);
        y1b = js_max(y1b, y + rx);
        let deg = qs(range(&mut rng, 0.0, 180.0));
        blobs.push(Blob {
            e: [x, y, rx, r],
            m: rotate_about(deg, x, y),
        });
        i += 1.0;
    }
    let pad = 4.0 * u;
    let fx = js_max(0.0, (x0b - pad).floor());
    let fy = js_max(0.0, (y0b - pad).floor());
    let gas_region = [
        fx,
        fy,
        js_max(1.0, js_min(w, (x1b + pad).ceil()) - fx),
        js_max(1.0, js_min(h, (y1b + pad).ceil()) - fy),
    ];

    // The gas's rng calls happen here, in order; it is drawn later, under the text fade.
    let amount = p.num(CLOUDS);
    let dust = p.flag(DUST);
    let mut seeds = [0.0; 4];
    if amount > 0.0 {
        seeds = [(); 4].map(|_| (next(&mut rng) * 9999.0).floor());
        if dust {
            next(&mut rng);
        }
    }

    // Stars, written now into their own buffers (small ones first, then bright ones, when drawn).
    let star = rgb(p.str(STAR));
    let tints = [
        star,
        star,
        WHITE,
        rgb("#cfe0ff"),
        rgb("#ffe2bf"),
        mix(p.str(STAR), p.str(C3), 0.4),
    ];
    let glow: [GStop; 3] = [(0.0, WHITE, 0.9), (0.12, star, 0.35), (1.0, star, 0.0)];
    let touches = |x: f64, y: f64, r: f64| {
        zones
            .iter()
            .any(|z: &Box| x + r > z.x && x - r < z.x + z.w && y + r > z.y && y - r < z.y + z.h)
    };
    let (mut small, mut bright) = (W(Vec::new()), W(Vec::new()));
    let mut i = 0.0;
    while i < n_stars {
        let x = next(&mut rng) * w;
        let y = next(&mut rng) * h;
        let m = pow(next(&mut rng), 14.0);
        let r = (0.06 + 0.4 * m) * u;
        let col = rng.pick(&tints);
        let op = range(&mut rng, 0.2, 0.7) + 0.3 * m;
        if m > 0.45 && !touches(x, y, r * 10.0) {
            bright.radial_ellipse(
                [x, y, r * 6.0, r * 6.0],
                (0.5, 0.5, 0.5),
                &glow,
                0.25 + 0.5 * m,
                None,
            );
            if m > 0.8 {
                // The spikes: a `d` string of n() numbers, parsed back (so -0 reads as 0).
                let (s, t) = (r * 10.0, r * 0.22);
                let b = &mut bright;
                b.u8(10);
                b.u8(3);
                b.u8(0);
                b.u32(10);
                for (k, (px, py)) in [
                    (x - s, y),
                    (x, y - t),
                    (x + s, y),
                    (x, y + t),
                    (x, y - s),
                    (x + t, y),
                    (x, y + s),
                    (x - t, y),
                ]
                .into_iter()
                .enumerate()
                {
                    b.u8((k % 4 != 0) as u8);
                    b.f(qs(px));
                    b.f(qs(py));
                    if k % 4 == 3 {
                        b.u8(4);
                    }
                }
                b.u8(1);
                b.rgba(col, q(q(1.0) * q(0.45)));
                b.f(1.0);
                b.u8(0);
            }
            bright.solid(2, &[x, y, r, r], col, 1.0, None);
        } else {
            small.solid(2, &[x, y, r, r], col, q(q(1.0) * q(op)), None);
        }
        i += 1.0;
    }
    let mut i = 0.0;
    while i < n_dust {
        let mut x = next(&mut rng) * w;
        let mut y = next(&mut rng) * h;
        if band && i % 2.0 == 0.0 {
            let t = next(&mut rng);
            let spread =
                (next(&mut rng) + next(&mut rng) + next(&mut rng) - 1.5) * size_u * u * 0.9;
            x = a[0] + (b[0] - a[0]) * t + nx * spread;
            y = a[1] + (b[1] - a[1]) * t + ny * spread;
        }
        let r = range(&mut rng, 0.04, 0.1) * u;
        let op = range(&mut rng, 0.15, 0.6);
        small.solid(2, &[x, y, r, r], star, q(q(1.0) * q(op)), None);
        i += 1.0;
    }

    // Bright core: its rng call comes last.
    let core = (p.flag(CORE) && amount > 0.0).then(|| {
        let t = if drift {
            0.75
        } else {
            range(&mut rng, 0.4, 0.6)
        };
        along(t, a, b)
    });

    // Draw: space, gas, stars, grain, text.
    let mut o = W(Vec::with_capacity(small.0.len() + bright.0.len() + 8192));
    o.0.extend_from_slice(b"PGM1");
    o.u32(frame.out_w);
    o.u32(frame.out_h);
    o.f(frame.view_x);
    o.f(frame.view_y);
    let full = [0.0, 0.0, w, h];
    o.solid(1, &[0.0, 0.0, w, h, 0.0], rgb(bg), 1.0, None);

    if !zones.is_empty() {
        // nb-fade: the gas fades softly behind the text (a group whose mask is white with soft
        // black boxes, blurred in a linear group pinned to the canvas).
        o.group(1.0, None, 0.0, 1, true);
        o.u8(2);
        o.solid(1, &[0.0, 0.0, w, h, 0.0], WHITE, 1.0, None);
        o.group(1.0, Some(&full), 4.0 * u, 1, false);
        for z in zones {
            o.solid(
                1,
                &[z.x, z.y, z.w, z.h, 4.0 * u],
                [0; 3],
                q(q(0.8) * q(1.0)),
                None,
            );
        }
        o.u8(5);
        o.u8(3);
    }
    if !black {
        let stops = [
            (0.0, mix(p.str(BG), p.str(C1), 0.12), 1.0),
            (1.0, rgb(p.str(BG)), 0.0),
        ];
        let g = ((a[0] + b[0]) / 2.0 / w, (a[1] + b[1]) / 2.0 / h, 0.8);
        o.radial(
            1,
            &[0.0, 0.0, w, h, 0.0],
            [q(0.0), q(0.0), q(w), q(h)],
            g,
            &stops,
            1.0,
            None,
        );
    }
    if amount > 0.0 {
        let c1 = rgb(p.str(C1));
        // nb-haze: the blobs blurred, linear.
        o.group(0.35 * amount, Some(&full), size_u * u * 0.6, 1, false);
        let haze = q(q(0.5) * q(1.0));
        for bl in &blobs {
            o.solid(2, &bl.e, c1, haze, Some(&bl.m));
        }
        o.u8(5);
        // The gas: noise tinted by layer, its alpha from the blobs.
        let freq = 1.0 / (size_u * u * 0.55);
        o.u8(12);
        o.u32(2);
        o.source(1, qf(freq * 0.9), 2, seeds[0], false);
        o.source(0, qf(freq * 1.1), 4, seeds[2], false);
        let more = 0.25 * amount;
        let a1 = 1f64.min(0.55 + 0.45 * amount);
        let a2 = 1f64.min(0.4 + 0.45 * amount);
        let dark = if black {
            [0; 3]
        } else {
            mix(p.str(BG), "#000000", 0.4)
        };
        let layers: [Layer; 5] = [
            (0, 0, c1, 2.4, 0.95 - more, 0.8, a1),
            (0, 1, rgb(p.str(C3)), 3.0, 1.35 - more, 0.8, a1),
            (1, 0, rgb(p.str(C2)), -3.2, -0.95 - more, 0.25, a2),
            (
                1,
                1,
                mix(p.str(C2), "#ffffff", 0.45),
                -4.0,
                -0.7 - more,
                0.25,
                a2,
            ),
            (0, 2, dark, 4.0, 2.1, 1.2, 0.75),
        ];
        let n = if dust { 5 } else { 4 };
        o.u32(n as u32);
        for &(src, ch, c, gain, cut, blur, op) in &layers[..n] {
            o.u32(src);
            // tintMatrix(colour, gain, cut, channel), rounded.
            let mut m = [0.0; 20];
            m[4] = c[0] as f64 / 255.0;
            m[9] = c[1] as f64 / 255.0;
            m[14] = c[2] as f64 / 255.0;
            m[15 + ch] = gain;
            m[19] = -cut;
            o.qs(&m);
            o.f(q(op));
            o.f(q(blur * u));
        }
        o.qs(&gas_region);
        o.u8(0);
        o.f(1.0);
        let paint: [GStop; 4] = [
            (0.0, WHITE, 1.0),
            (0.3, WHITE, 0.75),
            (0.65, WHITE, 0.3),
            (1.0, WHITE, 0.0),
        ];
        for bl in &blobs {
            o.radial_ellipse(bl.e, (0.5, 0.5, 0.5), &paint, 1.0, Some(&bl.m));
        }
        o.u8(14);
    }
    if let Some([x, y]) = core {
        let r = size_u * u * 0.75;
        let stops = [
            (0.0, WHITE, 1.0),
            (0.06, mix(p.str(C2), "#ffffff", 0.75), 0.9),
            (0.3, rgb(p.str(C2)), 0.35),
            (1.0, rgb(p.str(C1)), 0.0),
        ];
        o.radial_ellipse([x, y, r, r], (0.5, 0.5, 0.5), &stops, 1.0, None);
    }
    if !zones.is_empty() {
        o.u8(5);
        // nb-zones: the stars under a white mask with opaque black holes.
        o.group(1.0, None, 0.0, 1, true);
        o.u8(2);
        o.solid(1, &[0.0, 0.0, w, h, 0.0], WHITE, 1.0, None);
        for z in zones {
            o.solid(1, &[z.x, z.y, z.w, z.h, 0.0], [0; 3], 1.0, None);
        }
        o.u8(3);
    }
    o.0.extend_from_slice(&small.0);
    o.0.extend_from_slice(&bright.0);
    if !zones.is_empty() {
        o.u8(5);
    }

    if grain > 0.0 {
        o.u8(13);
        o.source(1, 0.85, 2, 3.0, true);
        let mut m = [0.0; 20];
        for (i, v) in [
            2.4, 0.0, 0.0, 0.0, -0.7, 2.4, 0.0, 0.0, 0.0, -0.7, 2.4, 0.0, 0.0, 0.0, -0.7,
        ]
        .into_iter()
        .enumerate()
        {
            m[i] = v;
        }
        m[19] = 1f64.min(grain);
        o.qs(&m);
        o.qs(&[256.0, 256.0]);
        o.u8(1);
        o.f(1.0);
    }

    let mut externals = Vec::new();
    if !text.svg.is_empty() {
        // Ruling R1: output pixels (scene minus view), rounded outward, clamped to the image.
        let (vx, vy) = (frame.view_x, frame.view_y);
        let cx = |v: f64| js_min(frame.out_w as f64, js_max(0.0, v));
        let cy = |v: f64| js_min(frame.out_h as f64, js_max(0.0, v));
        let x0 = cx((0.0 - vx).floor());
        let y0 = cy((0.0 - vy).floor());
        let bw = js_max(0.0, cx((0.0 + w - vx).ceil()) - x0);
        let bh = js_max(0.0, cy((0.0 + h - vy).ceil()) - y0);
        o.u8(15);
        o.u32(0);
        for v in [x0, y0, bw, bh] {
            o.f(v);
        }
        externals.push(ExternalRequest {
            svg_markup: text.svg,
            bounds: [x0 as u32, y0 as u32, bw as u32, bh as u32],
        });
    }
    o.u8(0);
    Ok(Scene {
        cmds: o.0,
        externals,
    })
}

#[cfg(test)]
mod tests;
