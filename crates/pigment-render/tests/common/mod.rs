//! Shared helpers for the parity tests: render a hand-written SVG with resvg (the reference) and
//! measure how close a Pigment render is to it, against the stage 1 fidelity bar
//! (`docs/plans/stage-1.md`): over the drawn region, PSNR at least 45 dB, at least 95% of pixels
//! within ±2, at least 99.5% within ±4, and no pixel more than 16 off.
//!
//! Every buffer here is premultiplied RGBA8, row major, the layout of `pigment_render::Image::rgba`.
//! resvg's pixmap type stays inside [`resvg_render`]; tests only see bytes.

#![allow(dead_code)] // Each test binary uses a different subset.

use std::fmt;

use pigment_render::Image;
use resvg::{tiny_skia, usvg};

/// A pixel rectangle: x, y, width, height. Clipped to the image when measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Region {
    pub const fn new(x: u32, y: u32, w: u32, h: u32) -> Self {
        Region { x, y, w, h }
    }

    /// The whole of a `w` x `h` image.
    pub const fn all(w: u32, h: u32) -> Self {
        Region { x: 0, y: 0, w, h }
    }

    /// The pixels touched by the box `x0..x1`, `y0..y1` (scene units), grown by `pad` pixels.
    pub fn around(x0: f32, y0: f32, x1: f32, y1: f32, pad: u32) -> Self {
        let lx = (x0.floor().max(0.0) as u32).saturating_sub(pad);
        let ly = (y0.floor().max(0.0) as u32).saturating_sub(pad);
        let hx = x1.ceil().max(0.0) as u32 + pad;
        let hy = y1.ceil().max(0.0) as u32 + pad;
        Region {
            x: lx,
            y: ly,
            w: hx - lx,
            h: hy - ly,
        }
    }
}

/// How close two images are over a region. Errors are per channel, in 0..=255 steps.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fidelity {
    /// Peak signal to noise ratio over every channel of every pixel, in dB (infinite when equal).
    pub psnr: f64,
    /// Share of pixels (0..1) whose worst channel is at most 2 off.
    pub within2: f64,
    /// Share of pixels (0..1) whose worst channel is at most 4 off.
    pub within4: f64,
    /// The largest error of any channel of any pixel.
    pub max_err: u8,
    /// Pixels measured.
    pub pixels: usize,
}

impl fmt::Display for Fidelity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "PSNR {:.2} dB, {:.3}% within ±2, {:.3}% within ±4, max error {}, {} px",
            self.psnr,
            self.within2 * 100.0,
            self.within4 * 100.0,
            self.max_err,
            self.pixels
        )
    }
}

pub const BAR_PSNR: f64 = 45.0;
pub const BAR_WITHIN2: f64 = 0.95;
pub const BAR_WITHIN4: f64 = 0.995;
pub const BAR_MAX_ERR: u8 = 16;

/// `svg_body` wrapped in an `<svg>` root of `w` x `h` user units with a matching viewBox.
pub fn svg(w: u32, h: u32, body: &str) -> String {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}">{body}</svg>"#
    )
}

/// resvg's rendering of a complete SVG document onto a transparent `w` x `h` canvas.
pub fn resvg_render(svg: &str, w: u32, h: u32) -> Vec<u8> {
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).expect("test SVG parses");
    let mut pixmap = tiny_skia::Pixmap::new(w, h).expect("canvas size");
    resvg::render(
        &tree,
        tiny_skia::Transform::identity(),
        &mut pixmap.as_mut(),
    );
    pixmap.take()
}

/// Compare `got` with `want` (both `width` pixels wide) over `region`.
pub fn fidelity(got: &[u8], want: &[u8], width: u32, region: Region) -> Fidelity {
    assert_eq!(got.len(), want.len(), "images differ in size");
    let width = width as usize;
    let height = got.len() / 4 / width.max(1);
    let x0 = (region.x as usize).min(width);
    let y0 = (region.y as usize).min(height);
    let x1 = (region.x as usize + region.w as usize).min(width);
    let y1 = (region.y as usize + region.h as usize).min(height);

    let (mut sq, mut n2, mut n4, mut max_err, mut pixels) = (0f64, 0usize, 0usize, 0u8, 0usize);
    for y in y0..y1 {
        for x in x0..x1 {
            let i = (y * width + x) * 4;
            let mut worst = 0u8;
            for c in 0..4 {
                let d = got[i + c].abs_diff(want[i + c]);
                sq += f64::from(d) * f64::from(d);
                worst = worst.max(d);
            }
            n2 += usize::from(worst <= 2);
            n4 += usize::from(worst <= 4);
            max_err = max_err.max(worst);
            pixels += 1;
        }
    }
    assert!(pixels > 0, "region {region:?} is empty");
    let mse = sq / (pixels * 4) as f64;
    let psnr = if mse == 0.0 {
        f64::INFINITY
    } else {
        10.0 * (255.0 * 255.0 / mse).log10()
    };
    Fidelity {
        psnr,
        within2: n2 as f64 / pixels as f64,
        within4: n4 as f64 / pixels as f64,
        max_err,
        pixels,
    }
}

/// Whether `f` meets the fidelity bar.
pub fn meets_bar(f: &Fidelity) -> bool {
    f.psnr >= BAR_PSNR
        && f.within2 >= BAR_WITHIN2
        && f.within4 >= BAR_WITHIN4
        && f.max_err <= BAR_MAX_ERR
}

/// Panic with the numbers unless `f` meets the fidelity bar.
pub fn assert_bar(name: &str, f: &Fidelity) {
    assert!(meets_bar(f), "{name}: below the fidelity bar: {f}");
}

/// Render `svg_body` (inside an `<svg>` the size of `got`) with resvg, check the reference drew
/// something in `region` (so the comparison is not vacuous), compare over `region`, print the
/// numbers (visible with `--nocapture`) and assert the bar. Returns the numbers.
pub fn assert_matches_svg(name: &str, got: &Image, svg_body: &str, region: Region) -> Fidelity {
    let want = resvg_render(&svg(got.width, got.height, svg_body), got.width, got.height);
    assert!(
        drew_in(&want, got.width, region),
        "{name}: the reference SVG drew nothing in {region:?}"
    );
    let f = fidelity(&got.rgba, &want, got.width, region);
    println!("fidelity {name}: {f}");
    assert_bar(name, &f);
    f
}

/// Whether any pixel of `rgba` inside `region` has non-zero alpha.
pub fn drew_in(rgba: &[u8], width: u32, region: Region) -> bool {
    let width = width as usize;
    let height = rgba.len() / 4 / width.max(1);
    let x1 = (region.x as usize + region.w as usize).min(width);
    let y1 = (region.y as usize + region.h as usize).min(height);
    (region.y as usize..y1)
        .any(|y| (region.x as usize..x1).any(|x| rgba[(y * width + x) * 4 + 3] != 0))
}

/// The premultiplied pixel at (`x`, `y`).
pub fn pixel(img: &Image, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * img.width + x) * 4) as usize;
    [
        img.rgba[i],
        img.rgba[i + 1],
        img.rgba[i + 2],
        img.rgba[i + 3],
    ]
}

/// Turbo's numbers over a sweep (Task 11 round 4): reported, not asserted against today's path.
#[derive(Debug, Default)]
pub struct TurboTally {
    /// Cases measured.
    pub cases: usize,
    /// Cases Turbo puts wholly on the cells.
    pub admitted: usize,
    /// Admitted cases that meet the bar against resvg.
    pub meet: usize,
    /// Admitted cases where today's path meets the bar.
    pub today_meets: usize,
    /// Admitted cases where today's path meets the bar and Turbo does not.
    pub flips: Vec<String>,
    /// Cases off the cells whose bytes differ from Fast's.
    pub not_fast: usize,
    /// The worst numbers over the admitted cases where today's path meets the bar (the others
    /// are below it whatever the cells do), and the most lost against today's there.
    pub psnr: f64,
    pub within2: f64,
    pub within4: f64,
    pub max_err: u8,
    pub db_lost: f64,
    pub max_err_gained: i32,
}

impl TurboTally {
    pub fn new() -> Self {
        TurboTally {
            psnr: f64::INFINITY,
            within2: 1.0,
            within4: 1.0,
            ..Default::default()
        }
    }

    /// One admitted case: Turbo's numbers `t` and today's `o` against resvg.
    pub fn admit(&mut self, id: &str, t: &Fidelity, o: &Fidelity) {
        self.admitted += 1;
        self.meet += usize::from(meets_bar(t));
        if !meets_bar(o) {
            return;
        }
        self.today_meets += 1;
        self.psnr = self.psnr.min(t.psnr);
        self.within2 = self.within2.min(t.within2);
        self.within4 = self.within4.min(t.within4);
        self.max_err = self.max_err.max(t.max_err);
        if t.psnr.is_finite() && o.psnr.is_finite() {
            self.db_lost = self.db_lost.max(o.psnr - t.psnr);
        }
        self.max_err_gained = self
            .max_err_gained
            .max(i32::from(t.max_err) - i32::from(o.max_err));
        if !meets_bar(t) {
            self.flips.push(format!("{id}: turbo {t} | today {o}"));
        }
    }

    /// Print the summary and every case Turbo takes below the bar where today's path meets it.
    pub fn print(&self, name: &str) {
        println!(
            "{name}: {} cases, {} on the cells in Turbo, {} of them meet the bar; {} where today's path meets the bar, of which {} miss in Turbo; worst there: PSNR {:.2} dB, {:.3}% within ±2, {:.3}% within ±4, max error {}; most lost against today's there: {:.2} dB, max error +{}; {} off the cells differ from Fast",
            self.cases,
            self.admitted,
            self.meet,
            self.today_meets,
            self.flips.len(),
            self.psnr,
            self.within2 * 100.0,
            self.within4 * 100.0,
            self.max_err,
            self.db_lost,
            self.max_err_gained,
            self.not_fast
        );
        for m in &self.flips {
            println!("  below the bar in Turbo only: {m}");
        }
    }
}
