//! Seedwall's shared text layer (`src/generators/shared/text.ts` and `safeArea.ts`), as the nebula
//! uses it: the clear zones the gas and stars keep out of, and the SVG markup of the quote and
//! paragraph that the host rasterises (an `external`). Same arithmetic in the same order, the same
//! JavaScript string rules (`trim`, `\s`, UTF-16 lengths, `String(number)`), so the zones and the
//! markup are the ones Seedwall computes.

use super::fonts::{FACES, Face};
use super::jsmath::round;

/// A box in canvas pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Box {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// What the text layer needs from the params.
pub struct TextParams<'a> {
    pub none: bool,
    pub line1: &'a str,
    pub line2: &'a str,
    pub paragraph: &'a str,
    pub position: &'a str,
    pub font: Font,
    pub size: f64,
    pub color: &'a str,
    pub safe_area: &'a str,
}

/// Seedwall's font keys (`FONT_KEYS`), in its order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Font {
    Serif = 0,
    Sans = 1,
    Mono = 2,
    Grotesk = 3,
    Display = 4,
    Hindi = 5,
}

impl Font {
    pub const NAMES: [&'static str; 6] = ["serif", "sans", "mono", "grotesk", "display", "hindi"];

    pub fn parse(s: &str) -> Option<Font> {
        const ALL: [Font; 6] = [
            Font::Serif,
            Font::Sans,
            Font::Mono,
            Font::Grotesk,
            Font::Display,
            Font::Hindi,
        ];
        Self::NAMES.iter().position(|&n| n == s).map(|i| ALL[i])
    }

    fn face(self, italic: bool) -> &'static Face {
        &FACES[self as usize * 2 + italic as usize]
    }

    /// The CSS fallback list after the face's own family (`FALLBACK`).
    fn fallback(self) -> &'static str {
        match self {
            Font::Serif => "Georgia, 'Times New Roman', serif",
            Font::Sans | Font::Grotesk => "Helvetica, Arial, sans-serif",
            Font::Mono => "Menlo, Consolas, monospace",
            Font::Display => "Georgia, serif",
            Font::Hindi => "'Noto Serif Devanagari', 'Kohinoor Devanagari', serif",
        }
    }
}

/// The text layer of one wallpaper.
pub struct Layout {
    /// The markup, empty when there is no text.
    pub svg: String,
    pub zones: Vec<Box>,
}

// ---------- JavaScript string rules ----------

/// ECMAScript WhiteSpace or LineTerminator: what `trim` removes and `\s` matches.
pub fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\u{9}'..='\u{d}'
            | ' '
            | '\u{a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
            | '\u{feff}'
    )
}

/// `String.prototype.trim`.
pub fn js_trim(s: &str) -> &str {
    s.trim_matches(is_js_space)
}

/// A string's `length` in JavaScript (UTF-16 code units).
pub fn utf16_len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

/// Seedwall's `n()`: `String(Math.round(v * 100) / 100)`.
///
/// `Math.round(v * 100) / 100` is the double nearest the decimal k / 100 (k = the rounded integer,
/// exact; the division is correctly rounded), and a decimal of at most 15 significant digits is the
/// shortest that reads back as its double, so `String` writes k / 100 itself, trailing zeros
/// dropped. Written with integers: no float formatting in the WASM build.
#[cfg(test)]
pub fn n(v: f64) -> String {
    let mut out = String::new();
    push_n(&mut out, v);
    out
}

/// Appends `n(v)` to `out`.
pub fn push_n(out: &mut String, v: f64) {
    let k = round(v * 100.0);
    if !k.is_finite() || k.abs() >= 1e15 {
        // Out of any size the generator lays out (8192 px): not reached.
        out.push_str("NaN");
        return;
    }
    if k == 0.0 {
        out.push('0');
        return;
    }
    if k < 0.0 {
        out.push('-');
    }
    let a = k.abs() as u64;
    let (mut int, frac) = (a / 100, a % 100);
    let mut digits = [0u8; 20];
    let mut i = digits.len();
    loop {
        i -= 1;
        digits[i] = b'0' + (int % 10) as u8;
        int /= 10;
        if int == 0 {
            break;
        }
    }
    for &d in &digits[i..] {
        out.push(d as char);
    }
    if frac != 0 {
        out.push('.');
        out.push((b'0' + (frac / 10) as u8) as char);
        if frac % 10 != 0 {
            out.push((b'0' + (frac % 10) as u8) as char);
        }
    }
}

/// Appends Seedwall's `esc(s)` to `out`.
fn push_esc(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
}

/// Appends `pieces`, where each `Ok` is markup and each `Err` a number for `n()`.
fn push_all(out: &mut String, pieces: &[Result<&str, f64>]) {
    for p in pieces {
        match *p {
            Ok(s) => out.push_str(s),
            Err(v) => push_n(out, v),
        }
    }
}

/// `Math.max(0, ...values)`. The values here are never NaN or -0.
fn max0(values: impl Iterator<Item = f64>) -> f64 {
    values.fold(0.0, |m, v| if v > m { v } else { m })
}

// ---------- measuring ----------

const VIRAMA: u32 = 0x94d;

fn is_consonant(c: u32) -> bool {
    (0x915..=0x939).contains(&c)
}

/// `measure(text, font, size, italic)`: the width from the metrics table.
#[inline(never)]
pub fn measure(text: &str, font: Font, size: f64, italic: bool) -> f64 {
    let face = font.face(italic);
    let mut cs = text.chars().map(|c| c as u32);
    let (mut cur, mut n1, mut n2) = (cs.next(), cs.next(), cs.next());
    let mut em = 0.0;
    while let Some(c) = cur {
        let w = if (32..127).contains(&c) {
            Some(face.widths[(c - 32) as usize])
        } else if (0x900..0x980).contains(&c) {
            face.deva.map(|d| d[(c - 0x900) as usize])
        } else {
            None
        };
        em += w.map_or(0.56, |k| k as f64 / 1000.0);
        if let (Some(conj), Some(VIRAMA), Some(next)) = (face.conj, n1, n2)
            && is_consonant(c)
            && is_consonant(next)
        {
            em += conj[((c - 0x915) * 37 + (next - 0x915)) as usize] as f64 / 1000.0;
        }
        (cur, n1, n2) = (n1, n2, cs.next());
    }
    em * size
}

/// `syllables(text)`: Devanagari syllables and runs of anything else.
fn syllables(text: &str) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    let (mut prev, mut start) = (0u32, 0usize);
    for (i, ch) in text.char_indices() {
        let c = ch as u32;
        let deva = (0x900..0x980).contains(&c);
        let mark = (0x900..=0x903).contains(&c)
            || ((0x93a..=0x94f).contains(&c) && c != 0x93d)
            || (0x951..=0x957).contains(&c)
            || c == 0x962
            || c == 0x963
            || c == 0x200c
            || c == 0x200d;
        let prev_deva = (0x900..0x980).contains(&prev);
        let join = i > 0
            && (mark || (prev == VIRAMA && is_consonant(c)) || (!deva && !prev_deva && prev != 0));
        if i > 0 && !join {
            out.push(text.get(start..i).unwrap_or(""));
            start = i;
        }
        prev = c;
    }
    if !text.is_empty() {
        out.push(text.get(start..).unwrap_or(""));
    }
    out
}

fn has_devanagari(s: &str) -> bool {
    s.chars().any(|c| ('\u{900}'..='\u{97f}').contains(&c))
}

/// One run of a quote line: `*italic*` (without the stars) or plain.
struct Run<'a> {
    text: &'a str,
    italic: bool,
}

/// `parseRuns(s)`: `s.split(/(\*[^*]+\*)/g)`, empty parts dropped, `*...*` parts italic.
fn parse_runs<'a>(s: &'a str) -> Vec<Run<'a>> {
    let mut out: Vec<Run<'a>> = Vec::new();
    let mut part = |p: &'a str| {
        // `part.length > 2` with a '*' at both ends: italic, without the stars.
        if p.len() > 2 && p.starts_with('*') && p.ends_with('*') {
            out.push(Run {
                text: p.get(1..p.len() - 1).unwrap_or(""),
                italic: true,
            });
        } else if !p.is_empty() {
            out.push(Run {
                text: p,
                italic: false,
            });
        }
    };
    let b = s.as_bytes();
    let (mut last, mut i) = (0usize, 0usize);
    while i < b.len() {
        // A match: '*', at least one non-'*', '*'. '*' is ASCII, so byte offsets are char bounds.
        if b[i] == b'*' && i + 1 < b.len() && b[i + 1] != b'*' {
            match b[i + 1..].iter().position(|&c| c == b'*') {
                Some(k) => {
                    let end = i + 1 + k;
                    part(s.get(last..i).unwrap_or(""));
                    part(s.get(i..=end).unwrap_or(""));
                    last = end + 1;
                    i = end + 1;
                    continue;
                }
                None => break,
            }
        }
        i += 1;
    }
    part(s.get(last..).unwrap_or(""));
    out
}

fn runs_width(runs: &[Run], font: Font, size: f64) -> f64 {
    runs.iter()
        .fold(0.0, |w, r| w + measure(r.text, font, size, r.italic))
}

/// Appends `runsSvg(runs, x, font, size)` to `out`.
fn push_runs(out: &mut String, runs: &[Run], x: f64, font: Font, size: f64) {
    if !runs.iter().any(|r| has_devanagari(r.text)) {
        for r in runs {
            if r.italic {
                out.push_str("<tspan font-style=\"italic\">");
            }
            push_esc(out, r.text);
            if r.italic {
                out.push_str("</tspan>");
            }
        }
        return;
    }
    let mut cx = x;
    for r in runs {
        for syl in syllables(r.text) {
            if !js_trim(syl).is_empty() {
                let style = if r.italic {
                    "\" font-style=\"italic"
                } else {
                    ""
                };
                push_all(out, &[Ok("<tspan x=\""), Err(cx), Ok(style), Ok("\">")]);
                push_esc(out, syl);
                out.push_str("</tspan>");
            }
            cx += measure(syl, font, size, r.italic);
        }
    }
}

/// `wrap(text, font, size, maxW)`.
fn wrap(text: &str, font: Font, size: f64, max_w: f64) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for para in text.split('\n') {
        let mut cur = String::new();
        for word in para.split(is_js_space).filter(|w| !w.is_empty()) {
            if cur.is_empty() {
                cur.push_str(word);
                continue;
            }
            let len = cur.len();
            cur.push(' ');
            cur.push_str(word);
            if measure(&cur, font, size, false) > max_w {
                cur.truncate(len);
                lines.push(std::mem::replace(&mut cur, word.to_string()));
            }
        }
        lines.push(cur);
    }
    // `lines.filter((l, i, a) => l || i < a.length - 1)`: only an empty last line goes.
    if lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines
}

/// `lockScreenZones(size, mode)`.
fn lock_screen_zones(w: f64, h: f64, mode: &str) -> Vec<Box> {
    let mut zones = Vec::new();
    if mode != "clock" && mode != "clock-bottom" {
        return zones;
    }
    let r = h / w;
    let (top, bottom) = if r >= 1.6 {
        (0.3, 0.12)
    } else if r >= 1.0 {
        (0.24, 0.08)
    } else {
        (0.3, 0.1)
    };
    zones.push(Box {
        x: 0.0,
        y: 0.0,
        w,
        h: round(h * top),
    });
    if mode == "clock-bottom" {
        let hb = round(h * bottom);
        zones.push(Box {
            x: 0.0,
            y: h - hb,
            w,
            h: hb,
        });
    }
    zones
}

/// Appends `<g font-family=".." font-size=".." fill=".."` (the tag left open) to `svg`.
fn open_group(svg: &mut String, font: Font, size: f64, ink: &str) {
    let fam = font.face(false).family;
    let quote = if fam.contains(' ') { "'" } else { "" };
    // fontStack(key): the family, quoted when it has a space, then the fallbacks; escaped.
    let mut stack = String::new();
    push_all(
        &mut stack,
        &[Ok(quote), Ok(fam), Ok(quote), Ok(", "), Ok(font.fallback())],
    );
    svg.push_str("<g font-family=\"");
    push_esc(svg, &stack);
    push_all(svg, &[Ok("\" font-size=\""), Err(size), Ok("\" fill=\"")]);
    push_esc(svg, ink);
    svg.push('"');
}

/// Appends `<text x=".." y="..">` to `svg`.
fn open_text(svg: &mut String, x: f64, y: f64) {
    push_all(
        svg,
        &[Ok("<text x=\""), Err(x), Ok("\" y=\""), Err(y), Ok("\">")],
    );
}

/// `layoutText(p, size)` with Seedwall's default options.
pub fn layout(p: &TextParams, w: f64, h: f64) -> Layout {
    let safe = lock_screen_zones(w, h, p.safe_area);
    if p.none {
        return Layout {
            svg: String::new(),
            zones: safe,
        };
    }
    let u = w.min(h) / 100.0;
    let font = p.font;
    let ink = p.color;
    let inset = 9.0 * u;
    let pos = p.position;
    let mut quote: Vec<Vec<Run>> = Vec::new();
    for line in [p.line1, p.line2] {
        let t = js_trim(line);
        if !t.is_empty() {
            quote.push(parse_runs(t));
        }
    }

    let mut fs = p.size * u;
    let widest = max0(quote.iter().map(|r| runs_width(r, font, fs)));
    let max_w = w * 0.84 - if pos.contains('-') { inset } else { 0.0 };
    if widest > max_w {
        fs *= max_w / widest;
    }
    let lh = fs * 1.2;
    let qw = max0(quote.iter().map(|r| runs_width(r, font, fs)));
    let qh = if quote.is_empty() {
        0.0
    } else {
        lh * (quote.len() - 1) as f64 + fs
    };

    // -1 left, 1 right, 0 centre.
    let align: i8 = if pos.ends_with("left") {
        -1
    } else if pos.ends_with("right") {
        1
    } else {
        0
    };
    let qx = match align {
        -1 => inset,
        1 => w - inset - qw,
        _ => (w - qw) / 2.0,
    };
    let bottom = pos.starts_with("bottom");
    let qy = if pos.starts_with("top") {
        inset
    } else if bottom {
        h - inset - qh
    } else if pos == "upper" {
        h * 0.3 - qh / 2.0
    } else if pos == "lower" {
        h * 0.7 - qh / 2.0
    } else {
        (h - qh) / 2.0
    };

    // Paragraph.
    let ps = (0.85 * u).max((1.3 * u).min(fs * 0.3));
    let p_max_w = (30.0 * u).min(w * 0.5);
    let para_text = js_trim(p.paragraph);
    let para = if para_text.is_empty() {
        Vec::new()
    } else {
        wrap(para_text, Font::Sans, ps, p_max_w)
    };
    let plh = ps * 1.55;
    let pw = max0(para.iter().map(|l| measure(l, Font::Sans, ps, false)));
    let ph = if para.is_empty() {
        0.0
    } else {
        plh * (para.len() - 1) as f64 + ps
    };

    let (px, py);
    if align == 0 {
        let x = w - inset - p_max_w * 0.9;
        px = if x < w / 2.0 { (w - pw) / 2.0 } else { x };
        py = h - inset - ph;
    } else {
        px = if align < 0 { qx } else { w - inset - pw };
        py = if bottom {
            qy - fs * 1.4 - ph
        } else {
            qy + qh + fs * 0.9
        };
    }

    let mut svg = String::from("<g class=\"ws-text\">");
    let mut zones = Vec::new();
    let pad = 1.0 * fs * 1.1;
    if !quote.is_empty() {
        open_group(&mut svg, font, fs, ink);
        svg.push('>');
        for (i, runs) in quote.iter().enumerate() {
            let lw = runs_width(runs, font, fs);
            let lx = match align {
                -1 => qx,
                1 => qx + qw - lw,
                _ => qx + (qw - lw) / 2.0,
            };
            open_text(&mut svg, lx, qy + fs * 0.8 + i as f64 * lh);
            push_runs(&mut svg, runs, lx, font, fs);
            svg.push_str("</text>");
        }
        svg.push_str("</g>");
        zones.push(Box {
            x: qx - pad * 1.6,
            y: qy - pad,
            w: qw + pad * 3.2,
            h: qh + pad * 2.0,
        });
    }
    if !para.is_empty() {
        open_group(&mut svg, Font::Sans, ps, ink);
        svg.push_str(" fill-opacity=\"0.78\">");
        for (i, l) in para.iter().enumerate() {
            let lx = if align > 0 {
                px + pw - measure(l, Font::Sans, ps, false)
            } else {
                px
            };
            open_text(&mut svg, lx, py + ps * 0.8 + i as f64 * plh);
            push_esc(&mut svg, l);
            svg.push_str("</text>");
        }
        svg.push_str("</g>");
        let pp = ps * 2.2;
        zones.push(Box {
            x: px - pp,
            y: py - pp,
            w: pw + pp * 2.0,
            h: ph + pp * 2.0,
        });
    }
    svg.push_str("</g>");
    zones.extend(safe);
    Layout { svg, zones }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn n_prints_as_javascript_does() {
        for (v, s) in [
            (0.0, "0"),
            (-0.0, "0"),
            (-0.001, "0"),
            (1.0, "1"),
            (-2.5, "-2.5"),
            (12.345, "12.35"),
            (0.1 + 0.2, "0.3"),
            (1234.5649, "1234.56"),
            (0.05, "0.05"),
            (-0.07, "-0.07"),
            (100.1, "100.1"),
            (1.005, "1"),
            (8191.995, "8192"),
        ] {
            assert_eq!(n(v), s, "{v}");
        }
        // Every k / 100 up to 10^6 prints as Rust's shortest round trip of the same double.
        for k in (-100_000_000i64..100_000_000).step_by(997) {
            let v = k as f64 / 100.0;
            assert_eq!(n(v), format!("{v}"), "{k}");
        }
    }

    #[test]
    fn runs_split_as_the_regex_does() {
        let r = |s: &str| {
            parse_runs(s)
                .into_iter()
                .map(|r| format!("{}{}", if r.italic { "/" } else { "" }, r.text))
                .collect::<Vec<_>>()
        };
        assert_eq!(r("Look *further*."), ["Look ", "/further", "."]);
        assert_eq!(r("**a*b*"), ["*", "/a", "b*"]);
        assert_eq!(r("***"), ["/*"]);
        assert_eq!(r("*"), ["*"]);
        assert_eq!(r("a *b"), ["a *b"]);
        assert_eq!(r("*x**y*"), ["/x", "/y"]);
        assert!(r("").is_empty());
    }

    #[test]
    fn trim_and_wrap_follow_javascript() {
        assert_eq!(js_trim("\u{feff} a \u{3000}"), "a");
        assert_eq!(js_trim("\u{85}a"), "\u{85}a");
        assert_eq!(utf16_len("a😀"), 3);
        let lines = wrap(
            "one two three four five six seven eight nine ten",
            Font::Sans,
            10.0,
            60.0,
        );
        assert!(lines.len() > 1);
        assert_eq!(wrap("a\n", Font::Sans, 10.0, 60.0), ["a"]);
        assert_eq!(wrap("\na", Font::Sans, 10.0, 60.0), ["", "a"]);
    }

    #[test]
    fn syllables_join_marks() {
        assert_eq!(syllables("नमस्ते ab"), ["न", "म", "स्ते", " ab"]);
    }
}
