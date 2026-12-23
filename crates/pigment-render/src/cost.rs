//! A command buffer's work, as features a caller weighs to predict render time before rendering
//! (stage 2's CPU guard: `@pigment/render/svg`'s `planSvg` fits the weights and picks a strip
//! count that keeps each Worker request under its CPU limit).
//!
//! The features are cheap to compute (one decode and one walk, no rasterising) and deliberately
//! coarse: areas come from bounding boxes in device pixels, clipped to the canvas. They split
//! into work every strip repeats whatever rows it renders (decoding, flattening and planning the
//! geometry) and work that divides across strips (pixels), so a caller can fit both.

use crate::cmd::{self, Matrix, NoiseLayersOpts, Op, Region, Segment, Shape};

/// How many features [`features`] returns.
pub const COUNT: usize = 12;

/// The features' names, in [`features`]' order.
pub const NAMES: [&str; COUNT] = [
    // Work per strip, whatever its rows.
    "one",
    "draws",
    "segments",
    "groups",
    // Work per pixel (divides across strips), in megapixels.
    "canvas_mp",
    "drawn_mp",
    "group_mp",
    "blur_full_mp",
    "blur_grid_mp",
    "noise_mp",
    "noise_grid_mp",
    "grain_mp",
];

/// The work in `cmds` (see [`NAMES`]): counts, then areas in megapixels clipped to the canvas.
/// `blur_full_mp` is the area of blurs too small for the coarse grid
/// ([`crate::coarse::MIN_SIGMA`]), drawn at full resolution; `noise_mp` counts each noise source's
/// area once per octave, and `noise_grid_mp` the same for sources whose every layer is blurred,
/// which Fast and Turbo sample on a cell grid (nebula's clouds: far cheaper per pixel than
/// unblurred noise such as film grain on a full-frame rect); `grain_mp` is the canvas area a tiled grain op covers.
pub fn features(cmds: &[u8]) -> Result<[f64; COUNT], cmd::DecodeError> {
    let scene = cmd::decode(cmds)?;
    let canvas = (scene.width as f64, scene.height as f64);
    let view = (scene.view_x as f64, scene.view_y as f64);
    let mut f = [0.0f64; COUNT];
    f[0] = 1.0;
    f[4] = canvas.0 * canvas.1;
    let mut w = Walk { canvas, view, f };
    w.ops(&scene.ops);
    for v in &mut w.f[4..] {
        *v /= 1e6;
    }
    Ok(w.f)
}

struct Walk {
    canvas: (f64, f64),
    view: (f64, f64),
    f: [f64; COUNT],
}

type Box2 = (f64, f64, f64, f64);

impl Walk {
    /// The area of `b` (scene coordinates) on the canvas, in pixels.
    fn area(&self, b: Option<Box2>) -> f64 {
        let Some((x0, y0, x1, y1)) = b else {
            return 0.0;
        };
        let (x0, x1) = (
            (x0 - self.view.0).max(0.0),
            (x1 - self.view.0).min(self.canvas.0),
        );
        let (y0, y1) = (
            (y0 - self.view.1).max(0.0),
            (y1 - self.view.1).min(self.canvas.1),
        );
        if x1 > x0 && y1 > y0 && (x1 - x0).is_finite() && (y1 - y0).is_finite() {
            (x1 - x0) * (y1 - y0)
        } else {
            0.0
        }
    }

    fn whole(&self) -> Box2 {
        (
            self.view.0,
            self.view.1,
            self.view.0 + self.canvas.0,
            self.view.1 + self.canvas.1,
        )
    }

    fn region(&self, r: &Option<Region>) -> Box2 {
        match r {
            Some(r) => region_box(r),
            None => self.whole(),
        }
    }

    fn ops(&mut self, ops: &[Op]) {
        for op in ops {
            match op {
                Op::Fill { shape, opts, .. } => {
                    self.draw(shape, opts.transform.as_ref(), 0.0);
                }
                Op::Stroke {
                    shape, style, opts, ..
                } => {
                    self.draw(shape, opts.transform.as_ref(), style.width as f64);
                }
                Op::Group {
                    opts,
                    mask,
                    children,
                } => {
                    self.f[3] += 1.0;
                    let area = self.area(Some(self.region(&opts.region)));
                    self.f[6] += area;
                    if opts.blur > 0.0 {
                        if opts.blur >= crate::coarse::MIN_SIGMA {
                            self.f[8] += area;
                        } else {
                            self.f[7] += area;
                        }
                    }
                    if let Some(m) = mask {
                        self.f[6] += area;
                        self.ops(m);
                    }
                    self.ops(children);
                }
                Op::NoiseLayers { opts, shape } => {
                    self.noise(opts);
                    self.ops(shape);
                }
                Op::Grain(_) => {
                    let area = self.area(Some(self.whole()));
                    self.f[11] += area;
                    self.f[6] += area;
                }
                Op::External { bounds, .. } => {
                    self.f[6] += self.area(Some(region_box(bounds)));
                }
            }
        }
    }

    fn noise(&mut self, o: &NoiseLayersOpts) {
        let area = self.area(Some(region_box(&o.region)));
        for (i, s) in o.sources.iter().enumerate() {
            let mut users = o
                .layers
                .iter()
                .filter(|l| l.source as usize == i)
                .peekable();
            let coarse = users.peek().is_some() && users.all(|l| l.blur >= crate::blur::MIN_SIGMA);
            self.f[if coarse { 10 } else { 9 }] += area * s.octaves.max(1) as f64;
        }
        for l in &o.layers {
            self.f[6] += area;
            if l.blur > 0.0 {
                if l.blur >= crate::coarse::MIN_SIGMA {
                    self.f[8] += area;
                } else {
                    self.f[7] += area;
                }
            }
        }
    }

    fn draw(&mut self, shape: &Shape, t: Option<&Matrix>, stroke: f64) {
        self.f[1] += 1.0;
        let pts: Vec<(f64, f64)> = match shape {
            Shape::Rect { x, y, w, h, .. } => {
                self.f[2] += 4.0;
                corners((*x as f64, *y as f64, (*x + *w) as f64, (*y + *h) as f64))
            }
            Shape::Ellipse { cx, cy, rx, ry } => {
                self.f[2] += 4.0;
                let (cx, cy, rx, ry) = (*cx as f64, *cy as f64, *rx as f64, *ry as f64);
                corners((cx - rx, cy - ry, cx + rx, cy + ry))
            }
            Shape::Path { segments, .. } => {
                self.f[2] += segments.len() as f64;
                let mut p = Vec::with_capacity(segments.len() * 3);
                for s in segments {
                    match *s {
                        Segment::MoveTo(x, y) | Segment::LineTo(x, y) => {
                            p.push((x as f64, y as f64))
                        }
                        Segment::QuadTo(a, b, x, y) => {
                            p.push((a as f64, b as f64));
                            p.push((x as f64, y as f64));
                        }
                        Segment::CubicTo(a, b, c, d, x, y) => {
                            p.push((a as f64, b as f64));
                            p.push((c as f64, d as f64));
                            p.push((x as f64, y as f64));
                        }
                        Segment::Close => {}
                    }
                }
                p
            }
        };
        let b = bounds(pts.iter().map(|&p| apply(t, p)));
        let half = stroke / 2.0 * t.map_or(1.0, scale);
        let b = b.map(|(x0, y0, x1, y1)| (x0 - half, y0 - half, x1 + half, y1 + half));
        self.f[5] += self.area(b);
    }
}

fn region_box(r: &Region) -> Box2 {
    let (x, y) = (r.x as f64, r.y as f64);
    (x, y, x + r.w as f64, y + r.h as f64)
}

fn corners((x0, y0, x1, y1): Box2) -> Vec<(f64, f64)> {
    vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
}

fn apply(t: Option<&Matrix>, (x, y): (f64, f64)) -> (f64, f64) {
    match t {
        None => (x, y),
        Some(m) => {
            let m = m.map(|v| v as f64);
            (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
        }
    }
}

/// The transform's largest axis scale (for stroke widths).
fn scale(m: &Matrix) -> f64 {
    let m = m.map(|v| v as f64);
    m[0].hypot(m[1]).max(m[2].hypot(m[3]))
}

fn bounds(pts: impl Iterator<Item = (f64, f64)>) -> Option<Box2> {
    let mut b: Option<Box2> = None;
    for (x, y) in pts {
        if !(x.is_finite() && y.is_finite()) {
            continue;
        }
        b = Some(match b {
            None => (x, y, x, y),
            Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
        });
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_and_areas() {
        let s = crate::scenes::nebula_violet(200, 100);
        let f = features(&s.cmds).unwrap();
        assert_eq!(f[0], 1.0);
        assert!((f[4] - 0.02).abs() < 1e-12, "canvas 200 x 100 is 0.02 MP");
        assert!(f[1] > 0.0 && f[2] > 0.0 && f[9] + f[10] > 0.0, "{f:?}");
        for (v, n) in f.iter().zip(NAMES) {
            assert!(v.is_finite() && *v >= 0.0, "{n} = {v}");
        }
        assert!(features(&s.cmds[..s.cmds.len() - 1]).is_err());
    }
}
