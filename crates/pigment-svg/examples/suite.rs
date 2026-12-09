//! Fidelity run over resvg's test suite (or any folder of SVG files).
//!
//! ```sh
//! cargo run --release -p pigment-svg --example suite -- <resvg>/crates/resvg/tests/tests [out.tsv]
//! ```
//!
//! Each file is rendered by resvg (the oracle, at the document's size) and by pigment-svg +
//! Pigment (Fast), and compared over the whole image with the stage 1 fidelity bar: PSNR at
//! least 45 dB, at least 95% of pixels within ±2, at least 99.5% within ±4, max error 16 or
//! less. A file both readers reject counts as a pass. The last column counts the files that pass
//! when Pigment draws in Exact, to tell the reader's misses from Fast's approximations. Prints a table by category (the first two
//! path components) and, with a second argument, writes one line per file.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use pigment_render::{Quality, render};
use resvg::{tiny_skia, usvg};

/// The categories inside the proof of concept's scope (task-11-r14 track V).
const IN_SCOPE: &[&str] = &[
    "structure/svg",
    "structure/g",
    "structure/defs",
    "structure/use",
    "structure/transform",
    "structure/style-attribute",
    "structure/style",
    "shapes/rect",
    "shapes/circle",
    "shapes/ellipse",
    "shapes/line",
    "shapes/polyline",
    "shapes/polygon",
    "shapes/path",
    "painting/color",
    "painting/fill",
    "painting/fill-opacity",
    "painting/fill-rule",
    "painting/opacity",
    "painting/stroke",
    "painting/stroke-width",
    "painting/stroke-opacity",
    "painting/stroke-linecap",
    "painting/stroke-linejoin",
    "painting/stroke-dasharray",
    "painting/stroke-dashoffset",
    "paint-servers/linearGradient",
    "paint-servers/radialGradient",
    "paint-servers/stop",
    "paint-servers/stop-color",
    "paint-servers/stop-opacity",
    "filters/feGaussianBlur",
    "filters/feTurbulence",
];

#[derive(Default, Clone, Copy)]
struct Tally {
    total: usize,
    pass: usize,
    fail: usize,
    error: usize,
    warned: usize,
    panics: usize,
    /// Files that pass when Pigment draws in Exact instead of Fast.
    exact: usize,
    /// Passes that prove little: both reject the file, resvg draws nothing at all, or the file
    /// has text, which neither side draws (this oracle is built without resvg's `text`
    /// feature), so only what is around the text was compared.
    trivial: usize,
}

impl Tally {
    /// The pass rate without the trivial passes, or "-" when every file is trivial.
    fn non_trivial_rate(&self) -> String {
        let n = self.total - self.trivial;
        if n == 0 {
            "-".into()
        } else {
            format!(
                "{:.1}%",
                100.0 * (self.pass - self.trivial) as f64 / n as f64
            )
        }
    }
}

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            files(&p, out);
        } else if p.extension().is_some_and(|e| e == "svg") {
            out.push(p);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let root = PathBuf::from(args.get(1).expect("usage: suite <dir> [out.tsv]"));
    let mut list = Vec::new();
    files(&root, &mut list);
    let mut tallies: Vec<(String, Tally)> = Vec::new();
    let mut lines = String::new();
    let opt = usvg::Options::default();
    for path in &list {
        let rel = path.strip_prefix(&root).unwrap_or(path);
        let comps: Vec<_> = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        let cat = if comps.len() >= 3 {
            format!("{}/{}", comps[0], comps[1])
        } else {
            comps[0].clone()
        };
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        let want = usvg::Tree::from_str(&text, &opt).ok().and_then(|tree| {
            let size = tree.size().to_int_size();
            let mut pm = tiny_skia::Pixmap::new(size.width(), size.height())?;
            resvg::render(&tree, tiny_skia::Transform::identity(), &mut pm.as_mut());
            Some((size.width(), size.height(), pm.take()))
        });
        let got = std::panic::catch_unwind(|| {
            let c = pigment_svg::convert(&text).map_err(|e| e.to_string())?;
            let img = render(&c.commands, Quality::Fast, &[]).map_err(|e| format!("{e:?}"))?;
            let exact = render(&c.commands, Quality::Exact, &[]).map_err(|e| format!("{e:?}"))?;
            Ok::<_, String>((img.width, img.height, img.rgba, c.warnings, exact.rgba))
        });
        let t = match tallies.iter_mut().find(|(c, _)| *c == cat) {
            Some((_, t)) => t,
            None => {
                tallies.push((cat.clone(), Tally::default()));
                &mut tallies.last_mut().unwrap().1
            }
        };
        t.total += 1;
        let (status, detail) = match (got, want) {
            (Err(_), _) => {
                t.panics += 1;
                t.error += 1;
                ("panic", String::new())
            }
            (Ok(Err(_)), None) => {
                t.pass += 1;
                t.exact += 1;
                t.trivial += 1;
                ("pass", "both reject".to_string())
            }
            (Ok(Err(e)), Some(_)) => {
                t.error += 1;
                ("error", e)
            }
            (Ok(Ok((_, _, _, w, _))), None) => {
                t.fail += 1;
                ("fail", format!("resvg rejects; warnings: {}", w.join("; ")))
            }
            (Ok(Ok((w, h, rgba, warnings, exact))), Some((rw, rh, want))) => {
                if !warnings.is_empty() {
                    t.warned += 1;
                }
                if (w, h) != (rw, rh) {
                    t.fail += 1;
                    ("fail", format!("size {w}x{h} vs {rw}x{rh}"))
                } else {
                    let bar = |f: (f64, f64, f64, u8)| {
                        f.0 >= 45.0 && f.1 >= 0.95 && f.2 >= 0.995 && f.3 <= 16
                    };
                    let f = fidelity(&rgba, &want);
                    let ok = bar(f);
                    let exact_ok = bar(fidelity(&exact, &want));
                    t.exact += usize::from(exact_ok);
                    if ok {
                        t.pass += 1;
                        // Neither side draws the text: only what is around it is compared.
                        let skipped_text = warnings.iter().any(|w| w.contains("<text>"));
                        if skipped_text || want.iter().all(|&v| v == 0) {
                            t.trivial += 1;
                        }
                    } else {
                        t.fail += 1;
                    }
                    (
                        if ok { "pass" } else { "fail" },
                        format!(
                            "psnr {:.1} w2 {:.4} w4 {:.4} max {} exact {} | {}",
                            f.0,
                            f.1,
                            f.2,
                            f.3,
                            if exact_ok { "pass" } else { "fail" },
                            warnings.join("; ")
                        ),
                    )
                }
            }
        };
        let _ = writeln!(lines, "{status}\t{}\t{detail}", rel.display());
    }
    if let Some(out) = args.get(2) {
        std::fs::write(out, &lines).expect("write the per-file list");
    }
    let mut scope = Tally::default();
    let mut all = Tally::default();
    println!(
        "| Category | In scope | Files | Pass | Fail | Error | Warned | Pass rate | Exact pass | Trivial passes | Non-trivial pass rate |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|");
    for (cat, t) in &tallies {
        let s = IN_SCOPE.contains(&cat.as_str());
        for acc in [&mut all].into_iter().chain(s.then_some(&mut scope)) {
            acc.total += t.total;
            acc.pass += t.pass;
            acc.fail += t.fail;
            acc.error += t.error;
            acc.warned += t.warned;
            acc.panics += t.panics;
            acc.exact += t.exact;
            acc.trivial += t.trivial;
        }
        println!(
            "| {cat} | {} | {} | {} | {} | {} | {} | {:.0}% | {} | {} | {} |",
            if s { "yes" } else { "" },
            t.total,
            t.pass,
            t.fail,
            t.error,
            t.warned,
            100.0 * t.pass as f64 / t.total.max(1) as f64,
            t.exact,
            t.trivial,
            t.non_trivial_rate()
        );
    }
    for (name, t) in [("In scope", scope), ("All", all)] {
        println!(
            "| **{name}** | | {} | {} | {} | {} | {} | {:.1}% | {} | {} | {} |",
            t.total,
            t.pass,
            t.fail,
            t.error,
            t.warned,
            100.0 * t.pass as f64 / t.total.max(1) as f64,
            t.exact,
            t.trivial,
            t.non_trivial_rate()
        );
    }
    println!("panics: {}", all.panics);
}

/// (PSNR, share within ±2, share within ±4, max error) over the whole image.
fn fidelity(a: &[u8], b: &[u8]) -> (f64, f64, f64, u8) {
    let (mut sq, mut n2, mut n4, mut max_err) = (0f64, 0usize, 0usize, 0u8);
    let px = (a.len() / 4).max(1);
    for (p, q) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0) {
        let mut worst = 0u8;
        for c in 0..4 {
            let d = p[c].abs_diff(q[c]);
            sq += f64::from(d) * f64::from(d);
            worst = worst.max(d);
        }
        n2 += usize::from(worst <= 2);
        n4 += usize::from(worst <= 4);
        max_err = max_err.max(worst);
    }
    let mse = sq / (px * 4) as f64;
    let psnr = if mse == 0.0 {
        f64::INFINITY
    } else {
        10.0 * (65025.0 / mse).log10()
    };
    (psnr, n2 as f64 / px as f64, n4 as f64 / px as f64, max_err)
}
