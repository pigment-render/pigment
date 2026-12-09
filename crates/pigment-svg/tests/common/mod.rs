//! Shared helpers: render with resvg (the oracle) and with pigment-svg + Pigment, and compare
//! against the stage 1 fidelity bar (PSNR >= 45 dB, >= 95% of pixels within ±2, >= 99.5% within
//! ±4, max error <= 16), over the whole image.

#![allow(dead_code)]

use pigment_render::{Quality, render};
use resvg::{tiny_skia, usvg};

pub struct Fidelity {
    pub psnr: f64,
    pub within2: f64,
    pub within4: f64,
    pub max_err: u8,
}

impl Fidelity {
    pub fn meets_bar(&self) -> bool {
        self.psnr >= 45.0 && self.within2 >= 0.95 && self.within4 >= 0.995 && self.max_err <= 16
    }
}

pub fn resvg_render(svg: &str) -> (u32, u32, Vec<u8>) {
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).expect("resvg parses");
    let size = tree.size().to_int_size();
    let mut pm = tiny_skia::Pixmap::new(size.width(), size.height()).expect("size");
    resvg::render(&tree, tiny_skia::Transform::identity(), &mut pm.as_mut());
    (size.width(), size.height(), pm.take())
}

pub fn pigment_render(svg: &str) -> (u32, u32, Vec<u8>, Vec<String>) {
    let c = pigment_svg::convert(svg).expect("pigment-svg converts");
    let img = render(&c.commands, Quality::Fast, &[]).expect("pigment renders");
    (img.width, img.height, img.rgba, c.warnings)
}

pub fn fidelity(a: &[u8], b: &[u8]) -> Fidelity {
    assert_eq!(a.len(), b.len());
    let (mut sq, mut n2, mut n4, mut max_err) = (0f64, 0usize, 0usize, 0u8);
    let px = a.len() / 4;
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
    let mse = sq / (px * 4).max(1) as f64;
    Fidelity {
        psnr: if mse == 0.0 {
            f64::INFINITY
        } else {
            10.0 * (65025.0 / mse).log10()
        },
        within2: n2 as f64 / px.max(1) as f64,
        within4: n4 as f64 / px.max(1) as f64,
        max_err,
    }
}

/// Whether pigment-svg's rendering of `svg` (Fast) meets the bar against resvg, with no
/// warnings; the reason when it does not.
pub fn parity(svg: &str) -> Result<(), String> {
    let (rw, rh, want) = resvg_render(svg);
    let (w, h, got, warnings) = pigment_render(svg);
    if (w, h) != (rw, rh) {
        return Err(format!("size {w}x{h}, resvg {rw}x{rh}"));
    }
    if !warnings.is_empty() {
        return Err(format!("warnings: {warnings:?}"));
    }
    let f = fidelity(&got, &want);
    if !f.meets_bar() {
        return Err(format!(
            "PSNR {:.2}, within2 {:.4}, within4 {:.4}, max {}",
            f.psnr, f.within2, f.within4, f.max_err
        ));
    }
    Ok(())
}

/// Assert that pigment-svg's rendering of `svg` meets the bar against resvg, with no warnings.
pub fn assert_parity(svg: &str) {
    if let Err(e) = parity(svg) {
        panic!("{e}");
    }
}
