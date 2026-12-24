//! A mutation fuzzer for the SVG reader and the renderer behind it, with no dependencies: it
//! starts from the curated fixtures plus a document shaped like Seedwall's (blur filters in user
//! space, film grain, a mask, a clip, the nebula turbulence graph, a pattern, gradients, text),
//! mutates them (byte flips, cut, repeated and swapped ranges, hostile tokens spliced in: huge,
//! tiny and non-finite numbers, deep nesting, broken references, entities), and for every mutant
//! requires that `convert` returns, and that what it writes decodes, costs
//! (`pigment_render::cost`) and renders in Fast, Exact and Turbo and as a strip, without a panic.
//! Big documents are scaled down first (the viewBox stays, so geometry is unchanged).
//!
//! `PIGMENT_FUZZ_ITERS` sets the number of mutants (default 1500, about a minute in debug) and
//! `PIGMENT_FUZZ_SEED` the seed. A panic prints the seed, the iteration and the mutant; the
//! mutant is also written to `target/fuzz-failure.svg`.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use pigment_render::{Quality, render, render_png_strip};

const SEEDWALL_LIKE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="96" height="54" viewBox="0 0 1920 1080">
<defs>
<linearGradient id="bg" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#0b0221"/><stop offset="1" stop-color="#3a0ca3"/></linearGradient>
<radialGradient id="glow" cx="0.5" cy="0.5" r="0.5"><stop offset="0" stop-color="#fff" stop-opacity="0.8"/><stop offset="1" stop-color="#fff" stop-opacity="0"/></radialGradient>
<filter id="blur" filterUnits="userSpaceOnUse" x="0" y="0" width="1920" height="1080"><feGaussianBlur stdDeviation="64"/></filter>
<filter id="soft" x="-50%" y="-50%" width="200%" height="200%"><feGaussianBlur stdDeviation="5.4"/></filter>
<filter id="grain" x="0" y="0" width="100%" height="100%" filterUnits="userSpaceOnUse"><feTurbulence type="fractalNoise" baseFrequency="0.85" numOctaves="2" seed="3" stitchTiles="stitch" result="t"/><feColorMatrix in="t" type="matrix" values="2.4 0 0 0 -0.7  2.4 0 0 0 -0.7  2.4 0 0 0 -0.7  0 0 0 0 0.12"/></filter>
<filter id="gas" x="0" y="0" width="1920" height="1080" filterUnits="userSpaceOnUse" color-interpolation-filters="sRGB"><feTurbulence type="fractalNoise" baseFrequency="0.004" numOctaves="4" seed="7" result="n"/><feColorMatrix in="n" type="matrix" values="0 0 0 0 0.6  0 0 0 0 0.2  0 0 0 0 0.9  1.8 0 0 0 -0.5" result="c"/><feComposite in="c" in2="SourceGraphic" operator="arithmetic" k1="1" result="m"/><feGaussianBlur in="m" stdDeviation="12" result="b"/><feMerge><feMergeNode in="b"/></feMerge></filter>
<mask id="zones" maskUnits="userSpaceOnUse" x="0" y="0" width="1920" height="1080"><rect width="1920" height="1080" fill="#fff"/><rect x="600" y="400" width="700" height="260" fill="#000"/></mask>
<clipPath id="clip"><circle cx="960" cy="540" r="400"/></clipPath>
<pattern id="dither" patternUnits="userSpaceOnUse" width="24" height="24"><rect width="24" height="24" fill="#123"/><g fill="#f80"><rect width="6" height="6"/><rect x="12" y="12" width="6" height="6"/></g></pattern>
<style>.ink{fill:#ffe3c4} #star{opacity:.7}</style>
</defs>
<rect width="1920" height="1080" fill="url(#bg)"/>
<g filter="url(#blur)" mask="url(#zones)"><ellipse cx="500" cy="400" rx="420" ry="200" fill="#7b2cbf" opacity="0.6"/><path d="M0 800 C 400 600, 900 1000, 1920 700 L1920 1080 L0 1080Z" fill="#ff4d6d"/></g>
<g clip-path="url(#clip)" transform="rotate(-28 960 540)"><rect x="200" y="300" width="1500" height="80" fill="#3ddcff" opacity="0.5"/><polyline points="0,0 100,50 200,0" stroke="#fff" stroke-width="3" fill="none" stroke-dasharray="4 2"/></g>
<rect width="1920" height="1080" fill="#fff" filter="url(#gas)"/>
<circle id="star" cx="1500" cy="200" r="30" fill="url(#glow)" filter="url(#soft)"/>
<rect x="100" y="100" width="300" height="200" fill="url(#dither)"/>
<use xlink:href="#star" x="-300" y="120"/>
<g class="ws-text" font-family="'Instrument Serif', Georgia, serif" font-size="96" fill="#fff"><text x="700" y="560" class="ink">Look <tspan font-style="italic">further</tspan>.</text></g>
<rect width="1920" height="1080" fill="#fff" filter="url(#grain)"/>
</svg>"##;

/// Tokens spliced in at random: numbers the reader must survive, structure that nests, refers to
/// itself or to nothing, and entity tricks.
const TOKENS: &[&str] = &[
    "1e39",
    "-1e39",
    "1e-39",
    "NaN",
    "inf",
    "-0",
    "0",
    "99999999",
    "-99999999",
    "1e308",
    "0.000001",
    " width=\"8192\"",
    " height=\"0\"",
    " viewBox=\"0 0 0 0\"",
    " viewBox=\"0 0 1e30 1e-30\"",
    " transform=\"scale(1e30)\"",
    " transform=\"matrix(0 0 0 0 0 0)\"",
    " transform=\"rotate(1e9)\"",
    " stdDeviation=\"1e6\"",
    " stdDeviation=\"-5\"",
    " numOctaves=\"999\"",
    " baseFrequency=\"1e9\"",
    " stroke-width=\"1e9\"",
    " stroke-dasharray=\"0 0\"",
    " stroke-dasharray=\"1e-9\"",
    " r=\"1e30\"",
    " rx=\"-1\"",
    " opacity=\"nan\"",
    " offset=\"2\"",
    " fill=\"url(#bg)\"",
    " fill=\"url(#dither)\"",
    " filter=\"url(#gas)\"",
    " mask=\"url(#zones)\"",
    " clip-path=\"url(#clip)\"",
    " href=\"#star\"",
    " id=\"star\"",
    " id=\"bg\"",
    "<g>",
    "</g>",
    "<g filter=\"url(#blur)\">",
    "<use href=\"#star\"/>",
    "<svg>",
    "<text>",
    "<pattern>",
    "<path d=\"M0 0 C 1e30 1e30 -1e30 -1e30 5 5 A 1e9 1e-9 30 1 1 0 0 z\"/>",
    "<path d=\"M 1 1 L\"/>",
    "<polygon points=\"1 2 3\"/>",
    "<rect width=\"-1\" height=\"1e40\"/>",
    "&amp;",
    "&#0;",
    "&#x110000;",
    "&undefined;",
    "<![CDATA[x]]>",
    "<!-- c -->",
    "<?pi?>",
    "<!DOCTYPE svg [<!ENTITY a \"&b;&b;\"><!ENTITY b \"x\">]>",
    "\u{0}",
    "\u{feff}",
    "é",
    "𝄞",
];

/// A small xorshift: the fuzzer's only randomness, seeded, so a failure replays.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next() % n as u64) as usize
        }
    }
}

/// Byte offsets of `>` that end a tag (element content may go after them) and of the spot before
/// each tag's closing `>` or `/>` (an attribute may go there).
fn tag_ends(v: &[u8]) -> (Vec<usize>, Vec<usize>) {
    let (mut after, mut attr) = (Vec::new(), Vec::new());
    for (i, &c) in v.iter().enumerate() {
        if c == b'>' {
            after.push(i + 1);
            attr.push(if i > 0 && v[i - 1] == b'/' { i - 1 } else { i });
        }
    }
    (after, attr)
}

fn mutate(rng: &mut Rng, src: &[u8]) -> Vec<u8> {
    let mut v = src.to_vec();
    for _ in 0..1 + rng.below(4) {
        let n = v.len();
        let at = rng.below(n + 1);
        // Mostly mutations that keep the XML well formed, so the reader and the renderer see the
        // mutant; the rest fuzz the XML tokenizer itself.
        match rng.below(10) {
            0 if n > 0 => {
                let i = rng.below(n);
                v[i] ^= 1 << rng.below(8);
            }
            1 if n > 0 => {
                let len = rng.below((n - at.min(n)).min(64) + 1);
                v.drain(at..(at + len).min(n));
            }
            2 if n > 0 => {
                let from = rng.below(n);
                let len = rng.below((n - from).min(200) + 1);
                let piece = v[from..from + len].to_vec();
                v.splice(at..at, piece);
            }
            3..=5 => {
                // Replace a number with a hostile one.
                let start = rng.below(n.max(1));
                if let Some(off) = v[start.min(n)..].iter().position(u8::is_ascii_digit) {
                    let s = start + off;
                    let e = s + v[s..]
                        .iter()
                        .take_while(|c| c.is_ascii_digit() || **c == b'.')
                        .count();
                    let t = TOKENS[rng.below(11)].as_bytes().to_vec();
                    v.splice(s..e, t);
                }
            }
            6 | 7 => {
                // An attribute inside a random tag.
                let (_, attr) = tag_ends(&v);
                let attrs: Vec<&str> = TOKENS
                    .iter()
                    .copied()
                    .filter(|t| t.starts_with(' '))
                    .collect();
                if !attr.is_empty() {
                    let i = attr[rng.below(attr.len())];
                    v.splice(i..i, attrs[rng.below(attrs.len())].bytes());
                }
            }
            8 => {
                // An element (or entity, or text) between tags.
                let (after, _) = tag_ends(&v);
                let els: Vec<&str> = TOKENS
                    .iter()
                    .copied()
                    .filter(|t| !t.starts_with(' '))
                    .collect();
                if !after.is_empty() {
                    let i = after[rng.below(after.len())];
                    v.splice(i..i, els[rng.below(els.len())].bytes());
                }
            }
            _ => {
                // A whole element copied elsewhere (a tag through its `>`).
                let (after, _) = tag_ends(&v);
                if after.len() > 1 {
                    let end = after[rng.below(after.len())];
                    if let Some(start) = v[..end].iter().rposition(|&c| c == b'<') {
                        let piece = v[start..end].to_vec();
                        let to = after[rng.below(after.len())];
                        v.splice(to..to, piece);
                    }
                }
            }
        }
    }
    v
}

/// How far a mutant got.
#[derive(Default)]
struct Stats {
    converted: usize,
    rendered: usize,
}

/// Seedwall's fonts when they are beside this repo (SEEDWALL_DIR), so text is laid out too;
/// else none (text is then listed and skipped).
fn fonts() -> &'static [pigment_svg::Face] {
    static FONTS: std::sync::OnceLock<Vec<pigment_svg::Face>> = std::sync::OnceLock::new();
    FONTS.get_or_init(|| {
        let root = std::env::var("SEEDWALL_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../Seedwall"));
        let Ok(entries) = std::fs::read_dir(root.join("public/fonts")) else {
            return Vec::new();
        };
        let mut paths: Vec<PathBuf> = entries.filter_map(|e| Some(e.ok()?.path())).collect();
        paths.retain(|p| p.extension().is_some_and(|x| x == "ttf"));
        paths.sort();
        paths
            .iter()
            .filter_map(|p| pigment_svg::Face::parse(std::fs::read(p).ok()?).ok())
            .collect()
    })
}

/// Converts, costs and renders `text`; panics only if Pigment does.
fn exercise(text: &str, stats: &mut Stats) {
    let Ok(c) = pigment_svg::convert_with_fonts(text, fonts()) else {
        return;
    };
    stats.converted += 1;
    let _ = pigment_render::cost::features(&c.commands, pigment_render::Quality::Turbo);
    // Keep the render small: a big canvas is tested for conversion and cost only.
    if (c.width as u64) * (c.height as u64) > 256 * 256 {
        return;
    }
    stats.rendered += 1;
    for q in [Quality::Fast, Quality::Exact, Quality::Turbo] {
        let _ = render(&c.commands, q, &[]);
    }
    if c.height > 1 {
        let _ = render_png_strip(
            &c.commands,
            Quality::Turbo,
            &[],
            false,
            pigment_render::encode::EncodeMode::Speed,
            (c.height / 3, c.height),
        );
    }
}

/// Shrinks the root's width and height (the viewBox keeps the geometry) so most mutants render.
fn shrink(svg: &str) -> String {
    let Some(i) = svg.find("<svg") else {
        return svg.to_string();
    };
    let Some(end) = svg[i..].find('>') else {
        return svg.to_string();
    };
    let head = &svg[i..i + end];
    let mut out = head.to_string();
    for (attr, v) in [("width", "64"), ("height", "48")] {
        let key = format!(" {attr}=\"");
        if let Some(a) = out.find(&key) {
            let s = a + key.len();
            if let Some(e) = out[s..].find('"') {
                out.replace_range(s..s + e, v);
            }
        }
    }
    if !head.contains("viewBox") {
        return [&svg[..i], &out, &svg[i + end..]].concat();
    }
    [&svg[..i], &out, &svg[i + end..]].concat()
}

fn corpus() -> Vec<String> {
    fn svgs(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).expect("fixtures").flatten() {
            let p = e.path();
            if p.is_dir() {
                svgs(&p, out);
            } else if p.extension().is_some_and(|x| x == "svg") {
                out.push(p);
            }
        }
    }
    let mut files = Vec::new();
    svgs(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures"),
        &mut files,
    );
    files.sort();
    let mut docs: Vec<String> = files
        .iter()
        .map(|f| shrink(&std::fs::read_to_string(f).expect("read")))
        .collect();
    docs.push(SEEDWALL_LIKE.to_string());
    docs
}

#[test]
fn the_seedwall_like_seed_converts_and_renders() {
    let c = pigment_svg::convert(SEEDWALL_LIKE).expect("converts");
    assert_eq!((c.width, c.height), (96, 54));
    assert!(
        c.unsupported.iter().any(|w| w.contains("text")),
        "{:?}",
        c.unsupported
    );
    let mut stats = Stats::default();
    exercise(SEEDWALL_LIKE, &mut stats);
    assert_eq!(stats.rendered, 1);
}

#[test]
fn mutants_never_panic() {
    let iters: usize = std::env::var("PIGMENT_FUZZ_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1500);
    let seed: u64 = std::env::var("PIGMENT_FUZZ_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0x5eed_2026);
    let docs = corpus();
    let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut failure = None;
    let mut stats = Stats::default();
    for i in 0..iters {
        let src = docs[rng.below(docs.len())].as_bytes();
        let mutant = String::from_utf8_lossy(&mutate(&mut rng, src)).into_owned();
        if let Err(e) = catch_unwind(AssertUnwindSafe(|| exercise(&mutant, &mut stats))) {
            let msg = e
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            failure = Some((i, msg, mutant));
            break;
        }
    }
    std::panic::set_hook(prev);
    eprintln!(
        "fuzz: {iters} mutants, {} converted, {} rendered",
        stats.converted, stats.rendered
    );
    if let Some((i, msg, mutant)) = failure {
        let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/fuzz-failure.svg");
        let _ = std::fs::write(&out, &mutant);
        panic!(
            "seed {seed}, iteration {i}: panicked with `{msg}` (mutant in {}):\n{mutant}",
            out.display()
        );
    }
}
