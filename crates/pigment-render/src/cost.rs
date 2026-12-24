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
pub const COUNT: usize = 15;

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
    // Counts of the contours a strip touches (their box, grown as the areas are): the segments of
    // the fills and of the strokes it flattens, strokes and rasterises.
    "fill_segments",
    "stroke_segments",
    // The segments of hairlines (a mapped width of a pixel or less) a strip draws: drawn one by
    // one, far cheaper than a wider stroke's.
    "hairline_segments",
];

/// The `grain_mp` a pixel of a tile sampled bicubically counts for: about 28 ms per megapixel in
/// WASM (Apple M series), where the model fitted on Seedwall puts a grain at 1.1.
const BICUBIC_GRAINS: usize = 26;

/// The features that are areas (megapixels); the others are counts.
const AREAS: std::ops::Range<usize> = 4..12;

/// The work in `cmds` (see [`NAMES`]): counts, then areas in megapixels clipped to the canvas.
/// `blur_full_mp` is the area of blurs too small for the coarse grid
/// ([`crate::coarse::MIN_SIGMA`]), drawn at full resolution; `noise_mp` counts each noise source's
/// area once per octave, and `noise_grid_mp` the same for sources whose every layer is blurred,
/// which Fast and Turbo sample on a cell grid (nebula's clouds: far cheaper per pixel than
/// unblurred noise such as film grain on a full-frame rect); `grain_mp` is the canvas area a tiled grain op covers.
pub fn features(cmds: &[u8], quality: crate::Quality) -> Result<[f64; COUNT], cmd::DecodeError> {
    let work = Work::of(cmds, quality)?;
    Ok(work.strip((0, work.height)))
}

/// [`features`] of each strip `render_rows` draws when the canvas is split as
/// `@pigment/render`'s `splitRows(height, k, align)` splits it, for `k` from 1 to `max_k`: the
/// strips of 1, then of 2, and so on, in row order (`k` strips each, fewer when the height has
/// fewer than `k` multiples of `align`). A strip's areas are the parts of each layer and draw a
/// strip render makes in Fast and Turbo: its rows and the guard rows around them, and in a layer
/// with effects the effect's reach around those (on Fast's and Turbo's coarse grid, the blur's
/// cells are made whole and the full-resolution layer only on those rows). The features differ by
/// `quality` where Turbo puts a layer on the grid that Fast does not ([`crate::fast::coarse`]).
pub fn strip_features(
    cmds: &[u8],
    max_k: u32,
    align: u32,
    quality: crate::Quality,
) -> Result<Vec<[f64; COUNT]>, cmd::DecodeError> {
    let work = Work::of(cmds, quality)?;
    let mut out = Vec::new();
    for k in 1..=max_k {
        for rows in split_rows(work.height, k, align) {
            out.push(work.strip(rows));
        }
    }
    Ok(out)
}

/// `splitRows` of `@pigment/render` (packages/render/src/strips.ts): `n` row ranges covering
/// `0..height`, as even as whole multiples of `align` rows allow.
pub fn split_rows(height: u32, n: u32, align: u32) -> Vec<(u32, u32)> {
    let (h, align) = (u64::from(height), u64::from(align.max(1)));
    let units = h.div_ceil(align);
    let k = u64::from(n.max(1)).min(units);
    // `Math.round(units * i / k)`: halves round up.
    let at = |i: u64| (((2 * units * i + k) / (2 * k)) * align).min(h) as u32;
    (0..k)
        .map(|i| (at(i), at(i + 1)))
        .filter(|(a, b)| b > a)
        .collect()
}

/// A command buffer's work, gathered once: the counts every strip repeats, and the areas as boxes
/// with the rows a strip grows them by.
struct Work {
    width: u32,
    height: u32,
    counts: [f64; 4],
    items: Vec<Item>,
    /// Segment counts: per feature and grow, the segments' top rows and bottom rows, sorted (a
    /// strip counts those whose rows meet its own, grown).
    segs: Vec<Segs>,
}

/// One feature's segments drawn under one grow: their top and bottom rows, each sorted.
struct Segs {
    feature: u8,
    grow: f64,
    tops: Vec<f64>,
    bottoms: Vec<f64>,
}

/// An area feature's box (device pixels, canvas coordinates) and its growth in a strip: a strip
/// of rows `y0..y1` makes the rows `y0 - grow..y1 + grow` of it (all of it for an infinite grow).
struct Item {
    feature: u8,
    /// What a strip that touches the box adds, whatever its rows (for an area in pixels, a tile's
    /// own work); `None` for the box's own area.
    count: Option<f64>,
    x0: f64,
    x1: f64,
    y0: f64,
    y1: f64,
    grow: f64,
}

impl Work {
    fn of(cmds: &[u8], quality: crate::Quality) -> Result<Work, cmd::DecodeError> {
        let scene = cmd::decode(cmds)?;
        Ok(Work::of_ops(
            &scene.ops,
            (scene.width, scene.height),
            (scene.view_x as f64, scene.view_y as f64),
            quality == crate::Quality::Turbo,
        ))
    }

    fn of_ops(ops: &[Op], size: (u32, u32), view: (f64, f64), turbo: bool) -> Work {
        let mut w = Walk {
            turbo,
            canvas: (size.0 as f64, size.1 as f64),
            view,
            within: None,
            counts: [1.0, 0.0, 0.0, 0.0],
            items: Vec::new(),
            segs: Vec::new(),
            grow: f64::from(crate::render::STRIP_GUARD),
        };
        w.push(4, Some(w.whole()));
        w.ops(ops);
        for s in &mut w.segs {
            s.tops.sort_by(f64::total_cmp);
            s.bottoms.sort_by(f64::total_cmp);
        }
        Work {
            width: size.0,
            height: size.1,
            counts: w.counts,
            items: w.items,
            segs: w.segs,
        }
    }

    /// The features of the strip of rows `y0..y1`.
    fn strip(&self, (y0, y1): (u32, u32)) -> [f64; COUNT] {
        let (y0, y1) = (f64::from(y0), f64::from(y1));
        let (w, h) = (f64::from(self.width), f64::from(self.height));
        let mut f = [0.0f64; COUNT];
        f[..4].copy_from_slice(&self.counts);
        for it in &self.items {
            let (lo, hi) = if it.grow.is_finite() {
                ((y0 - it.grow).max(0.0), (y1 + it.grow).min(h))
            } else {
                (0.0, h)
            };
            let rows = it.y1.min(hi) - it.y0.max(lo);
            let cols = it.x1.min(w) - it.x0.max(0.0);
            if rows > 0.0 && cols > 0.0 {
                f[usize::from(it.feature)] += it.count.unwrap_or(rows * cols);
            }
        }
        for sg in &self.segs {
            let (lo, hi) = if sg.grow.is_finite() {
                ((y0 - sg.grow).max(0.0), (y1 + sg.grow).min(h))
            } else {
                (0.0, h)
            };
            // Those whose rows meet lo..hi: all, less the ones ending at or above lo and the
            // ones starting at or below hi.
            let above = sg.bottoms.partition_point(|&b| b <= lo);
            let below = sg.tops.len() - sg.tops.partition_point(|&t| t < hi);
            f[usize::from(sg.feature)] += (sg.tops.len() - above - below) as f64;
        }
        for v in &mut f[AREAS] {
            *v /= 1e6;
        }
        f
    }
}

struct Walk {
    /// Turbo's coarse grid ([`crate::fast::coarse`]).
    turbo: bool,
    canvas: (f64, f64),
    view: (f64, f64),
    counts: [f64; 4],
    items: Vec<Item>,
    segs: Vec<Segs>,
    /// The rows a strip grows what is drawn here by: the guard rows, plus every enclosing
    /// layer's effect reach and guard; infinite inside a layer made whole.
    grow: f64,
    /// The region of the innermost group with one: a tile there is drawn and repeated in it only.
    within: Option<Box2>,
}

type Box2 = (f64, f64, f64, f64);

impl Walk {
    /// Adds `b` (scene coordinates) to feature `feature`: its area, or `count` for a count.
    fn push(&mut self, feature: u8, b: Option<Box2>) {
        self.push_item(feature, b, None);
    }

    fn push_count(&mut self, feature: u8, b: Option<Box2>, count: f64) {
        self.push_item(feature, b, Some(count));
    }

    fn push_item(&mut self, feature: u8, b: Option<Box2>, count: Option<f64>) {
        let Some((x0, y0, x1, y1)) = b else {
            return;
        };
        let (x0, x1) = (x0 - self.view.0, x1 - self.view.0);
        let (y0, y1) = (y0 - self.view.1, y1 - self.view.1);
        if [x0, x1, y0, y1].iter().all(|v| !v.is_nan()) && x1 > x0 && y1 > y0 {
            self.items.push(Item {
                feature,
                count,
                x0,
                x1,
                y0,
                y1,
                grow: self.grow,
            });
        }
    }

    /// Counts one segment of `feature` whose box (scene coordinates) is `b`, under this grow.
    fn push_seg(&mut self, feature: u8, b: Option<Box2>) {
        let Some((x0, y0, x1, y1)) = b else {
            return;
        };
        let (x0, x1) = (x0 - self.view.0, x1 - self.view.0);
        let (y0, y1) = (y0 - self.view.1, y1 - self.view.1);
        if [x0, x1, y0, y1].iter().any(|v| v.is_nan()) || x1 <= 0.0 || x0 >= self.canvas.0 {
            return;
        }
        let grow = self.grow;
        let at = match self
            .segs
            .iter()
            .position(|s| s.feature == feature && s.grow == grow)
        {
            Some(i) => i,
            None => {
                self.segs.push(Segs {
                    feature,
                    grow,
                    tops: Vec::new(),
                    bottoms: Vec::new(),
                });
                self.segs.len() - 1
            }
        };
        self.segs[at].tops.push(y0);
        self.segs[at].bottoms.push(y1);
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

    /// Runs `f` with what is drawn in it grown by `by` more rows in a strip.
    fn grown(&mut self, by: f64, f: impl FnOnce(&mut Walk)) {
        let keep = self.grow;
        self.grow += by;
        f(self);
        self.grow = keep;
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
                    self.counts[3] += 1.0;
                    // A layer in a strip: its rows the parent needs, grown by the effect's reach
                    // and the guard (`crate::render::window_cut`). On the coarse grid
                    // (`crate::fast::coarse`) the blur runs on every cell, the children are drawn
                    // into the cells within the blur's reach and two cells more
                    // (`crate::fast::strip_cells`), and the full-resolution layer (and its mask)
                    // only on the rows the parent needs; otherwise the blur at full resolution.
                    let coarse = crate::fast::coarse(opts, children, self.turbo);
                    let guard = f64::from(crate::render::STRIP_GUARD);
                    let margin = f64::from(crate::layer::effect_margin(opts)) + guard;
                    // The rows each part is grown by: the layer, the blur, the children.
                    let (layer, blur, drawn) = if coarse {
                        let cells = (2 + crate::fast::PASS_CELLS) as f64
                            * crate::fast::step(opts.blur) as f64;
                        (guard, f64::INFINITY, margin + cells)
                    } else {
                        (margin, margin, margin)
                    };
                    let region = Some(self.region(&opts.region));
                    self.grown(layer, |w| {
                        w.push(6, region);
                        if let Some(m) = mask {
                            w.push(6, region);
                            w.ops(m);
                        }
                    });
                    if opts.blur > 0.0 {
                        self.grown(blur, |w| w.push(if coarse { 8 } else { 7 }, region));
                    }
                    let outer = self.within;
                    self.within = opts.region.as_ref().map(region_box).or(outer);
                    self.grown(drawn, |w| w.ops(children));
                    self.within = outer;
                }
                Op::NoiseLayers { opts, shape } => {
                    let max_blur = opts.layers.iter().map(|l| l.blur).fold(0.0f32, f32::max);
                    let by = f64::from(crate::layer::effect_margin(&cmd::GroupOpts {
                        blur: max_blur,
                        ..Default::default()
                    })) + f64::from(crate::render::STRIP_GUARD);
                    self.grown(by, |w| {
                        w.noise(opts);
                        w.ops(shape);
                    });
                }
                Op::Grain(_) => {
                    let whole = Some(self.whole());
                    self.push(11, whole);
                    self.push(6, whole);
                }
                Op::Tile { opts, children } => {
                    // The tile's own work, all of it in every strip that shows some of it.
                    let within = Some(self.within.unwrap_or(self.whole()));
                    let size = (opts.width, opts.height);
                    let own = Work::of_ops(children, size, (0.0, 0.0), self.turbo);
                    for (i, v) in own.strip((0, opts.height)).into_iter().enumerate().skip(1) {
                        if i < AREAS.start {
                            self.counts[i] += v;
                        } else if v > 0.0 {
                            let v = if AREAS.contains(&i) { v * 1e6 } else { v };
                            self.push_count(i as u8, within, v);
                        }
                    }
                    // Repeating it: about a grain's blit, or 16 samples a pixel.
                    let t = &opts.transform;
                    let blit = t[..4] == [1.0, 0.0, 0.0, 1.0];
                    // On the rows kept only: not the target's own guard rows.
                    let guard = f64::from(crate::render::STRIP_GUARD);
                    self.grown(-guard, |w| {
                        for _ in 0..if blit { 1 } else { BICUBIC_GRAINS } {
                            w.push(11, within);
                        }
                    });
                }
                Op::External { bounds, .. } => {
                    self.push(6, Some(region_box(bounds)));
                }
            }
        }
    }

    fn noise(&mut self, o: &NoiseLayersOpts) {
        let region = Some(region_box(&o.region));
        for (i, s) in o.sources.iter().enumerate() {
            let mut users = o
                .layers
                .iter()
                .filter(|l| l.source as usize == i)
                .peekable();
            let coarse = users.peek().is_some() && users.all(|l| l.blur >= crate::blur::MIN_SIGMA);
            for _ in 0..s.octaves.max(1) {
                self.push(if coarse { 10 } else { 9 }, region);
            }
        }
        for l in &o.layers {
            self.push(6, region);
            if l.blur > 0.0 {
                // Fast samples a layer on a grid of its blur's step; step 1 is full resolution.
                self.push(
                    if crate::fast::layer_step(l.blur) > 1 {
                        8
                    } else {
                        7
                    },
                    region,
                );
            }
        }
    }

    fn draw(&mut self, shape: &Shape, t: Option<&Matrix>, stroke: f64) {
        self.counts[1] += 1.0;
        // Each contour's segments, each a list of its points (from the point before it): a strip
        // builds the edges of a fill's pieces on its rows (`crate::raster`) and draws a
        // hairline's segments on them (`crate::hairline`), and strokes a wider stroke's contours
        // that reach them (`crate::stroke`).
        let contours: Vec<Vec<Vec<(f64, f64)>>> = match shape {
            Shape::Rect { x, y, w, h, .. } => {
                let c = corners((*x as f64, *y as f64, (*x + *w) as f64, (*y + *h) as f64));
                vec![(0..4).map(|i| vec![c[i], c[(i + 1) % 4]]).collect()]
            }
            Shape::Ellipse { cx, cy, rx, ry } => {
                let (cx, cy, rx, ry) = (*cx as f64, *cy as f64, *rx as f64, *ry as f64);
                let c = corners((cx - rx, cy - ry, cx + rx, cy + ry));
                vec![(0..4).map(|i| vec![c[i], c[(i + 1) % 4]]).collect()]
            }
            Shape::Path { segments, .. } => {
                let mut out: Vec<Vec<Vec<(f64, f64)>>> = Vec::new();
                let (mut last, mut start) = ((0.0, 0.0), (0.0, 0.0));
                for s in segments {
                    let pt = |x: f32, y: f32| (x as f64, y as f64);
                    let seg = match *s {
                        Segment::MoveTo(x, y) => {
                            (last, start) = (pt(x, y), pt(x, y));
                            out.push(Vec::new());
                            continue;
                        }
                        Segment::LineTo(x, y) => vec![last, pt(x, y)],
                        Segment::QuadTo(a, b, x, y) => vec![last, pt(a, b), pt(x, y)],
                        Segment::CubicTo(a, b, c, d, x, y) => {
                            vec![last, pt(a, b), pt(c, d), pt(x, y)]
                        }
                        Segment::Close => vec![last, start],
                    };
                    last = *seg.last().expect("a point");
                    if out.is_empty() {
                        out.push(Vec::new());
                    }
                    out.last_mut().expect("pushed").push(seg);
                }
                out
            }
        };
        let sc = t.map_or(1.0, scale);
        // The reach of a stroke's joins and caps, about as the stroker's cull judges it; a
        // hairline (a mapped width of a pixel or less) reaches a pixel or two.
        let hairline = stroke > 0.0 && stroke * sc <= 1.0;
        let half = if hairline { 2.0 } else { stroke * 0.75 * sc };
        let grow = |b: Option<Box2>| {
            b.map(|(x0, y0, x1, y1)| (x0 - half, y0 - half, x1 + half, y1 + half))
        };
        let all = contours.iter().flatten().flatten();
        let b = grow(bounds(all.map(|&q| apply(t, q))));
        self.push(5, b);
        let feature = match (stroke > 0.0, hairline) {
            (false, _) => 12,
            (true, false) => 13,
            (true, true) => 14,
        };
        for c in &contours {
            self.counts[2] += c.len() as f64 + 1.0;
            if stroke > 0.0 && !hairline {
                let cb = grow(bounds(c.iter().flatten().map(|&q| apply(t, q))));
                self.push_count(feature, cb, c.len() as f64);
            } else {
                for seg in c {
                    // A row each way: a flat piece still meets the rows it lies on.
                    let sb = bounds(seg.iter().map(|&q| apply(t, q))).map(|(x0, y0, x1, y1)| {
                        (x0 - half, y0 - half - 1.0, x1 + half, y1 + half + 1.0)
                    });
                    self.push_seg(feature, sb);
                }
            }
        }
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
    use crate::Quality;
    use crate::builder::SceneBuilder;
    use crate::cmd::{DrawOpts, GroupOpts, Paint};

    #[test]
    fn counts_and_areas() {
        let s = crate::scenes::nebula_violet(200, 100);
        let f = features(&s.cmds, crate::Quality::Fast).unwrap();
        assert_eq!(f[0], 1.0);
        assert!((f[4] - 0.02).abs() < 1e-12, "canvas 200 x 100 is 0.02 MP");
        assert!(f[1] > 0.0 && f[2] > 0.0 && f[9] + f[10] > 0.0, "{f:?}");
        for (v, n) in f.iter().zip(NAMES) {
            assert!(v.is_finite() && *v >= 0.0, "{n} = {v}");
        }
        assert!(features(&s.cmds[..s.cmds.len() - 1], crate::Quality::Fast).is_err());
    }

    #[test]
    fn strips_add_up_to_at_least_the_whole() {
        let s = crate::scenes::nebula_violet(300, 200);
        let whole = features(&s.cmds, crate::Quality::Fast).unwrap();
        let all = strip_features(&s.cmds, 4, 32, crate::Quality::Fast).unwrap();
        // 1 + 2 + 3 + 4 strips (200 rows hold 7 bands of 32).
        assert_eq!(all.len(), 10);
        assert_eq!(all[0], whole);
        for k in 2..=4 {
            let first = k * (k - 1) / 2;
            let strips = &all[first..first + k];
            for i in 0..COUNT {
                let sum: f64 = strips.iter().map(|f| f[i]).sum();
                if i < 4 {
                    assert!(
                        strips.iter().all(|f| f[i] == whole[i]),
                        "{} per strip",
                        NAMES[i]
                    );
                } else if !AREAS.contains(&i) {
                    // Counts of the draws a strip touches: none more than the whole has.
                    assert!(strips.iter().all(|f| f[i] <= whole[i]), "{}", NAMES[i]);
                } else {
                    assert!(sum >= whole[i] - 1e-9, "{}: {sum} < {}", NAMES[i], whole[i]);
                    assert!(
                        strips.iter().all(|f| f[i] <= whole[i] + 1e-9),
                        "{}",
                        NAMES[i]
                    );
                }
            }
            // The canvas divides exactly.
            let canvas: f64 = strips.iter().map(|f| f[4]).sum();
            assert!(canvas > whole[4] - 1e-9);
        }
    }

    /// A tile counts its own work once per strip and its repeats over the group's region, more
    /// when it is resampled.
    #[test]
    fn a_tile_counts_its_body_once() {
        let at = |m: [f32; 6]| {
            let mut b = SceneBuilder::new(100, 100);
            let opts = GroupOpts {
                region: Some(Region {
                    x: 0.0,
                    y: 0.0,
                    w: 100.0,
                    h: 20.0,
                }),
                ..GroupOpts::default()
            };
            let tile = cmd::TileOpts {
                width: 10,
                height: 10,
                transform: m,
                opacity: 1.0,
            };
            b.group(opts, None, |b| {
                b.tile(tile, |b| {
                    b.fill(
                        Shape::Rect {
                            x: 0.0,
                            y: 0.0,
                            w: 10.0,
                            h: 10.0,
                            rx: 0.0,
                        },
                        Paint::Solid([1.0; 4]),
                        DrawOpts::default(),
                    )
                })
            });
            b.finish()
        };
        let f = features(&at([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]), Quality::Fast).unwrap();
        assert_eq!((f[1], f[2]), (1.0, 5.0));
        assert!((f[5] - 100e-6).abs() < 1e-12 && (f[11] - 2000e-6).abs() < 1e-12);
        let turned = features(&at([0.0, 1.0, -1.0, 0.0, 0.0, 0.0]), Quality::Fast).unwrap();
        assert!((turned[11] / f[11] - BICUBIC_GRAINS as f64).abs() < 1e-9);
        // A strip clear of the region (and the guard rows) neither draws nor repeats it.
        let k2 = strip_features(&at([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]), 4, 1, Quality::Fast).unwrap();
        let last = k2.last().unwrap();
        assert_eq!((last[5], last[11]), (0.0, 0.0));
    }

    #[test]
    fn split_rows_matches_the_js() {
        // packages/render/test/strips.test.ts pins these too.
        assert_eq!(split_rows(1080, 1, 32), vec![(0, 1080)]);
        assert_eq!(
            split_rows(1080, 4, 32),
            vec![(0, 288), (288, 544), (544, 832), (832, 1080)]
        );
        assert_eq!(split_rows(630, 16, 32).len(), 16);
        assert_eq!(split_rows(40, 8, 32), vec![(0, 32), (32, 40)]);
        assert_eq!(split_rows(1, 3, 32), vec![(0, 1)]);
    }
}
