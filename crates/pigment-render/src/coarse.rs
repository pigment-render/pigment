//! Fast's coarse frame (Task 11 round 3, ruling R27): the smooth part of a scene is composited
//! once on a grid of 2 x 2 pixel cells, and one final pass per pixel makes the output.
//!
//! # The plan
//!
//! The frame splits the top-level ops in two ([`plan`]):
//!
//! - the **prefix**, the longest run of leading ops that are smooth at the 2 pixel scale
//!   ([`smooth`]): fills of the whole canvas (solid, or a gradient whose stops bend gently),
//!   gradient fills that fade to transparent before the shape's edge, blurred groups that Fast
//!   already computes on a grid with a blur of at least [`MIN_SIGMA`], and groups (masks
//!   included) made only of those. In Fast, noise layers are never on the cells; in
//!   [`Quality::Turbo`] (opt in, round 4) they are, when every layer is on Fast's grid (see
//!   `noise_on_cells`). The limits come from a measured sweep against resvg
//!   (`tests/coarse_rule.rs`). A blurred group or noise layers whose region cuts
//!   visible content is not smooth: resvg's falloff at the cut is a hard edge (round 2 measured
//!   three effects cases below the bar when it went to the grid), so it keeps today's
//!   full-resolution strips by staying off the grid.
//! - the **suffix**, everything after. When every op in it is a fill or stroke at most
//!   [`MAX_LEAF_ROWS`] tall (stars, dots), a plain group of those, or a grain that blits on whole
//!   pixels, it is drawn per band of [`BAND`] rows during the final pass (`Suffix::Bands`).
//!   Anything else (externals, masks, layers, effects) is drawn as today on a whole canvas made by
//!   the final pass (`Suffix::Whole`).
//!
//! No smooth prefix, or one with nothing blurred in it (fills alone gain little and lose
//! exactness): the frame is today's (every op on a full-resolution canvas). Exact never uses this
//! module's grid.
//!
//! # The cell grid
//!
//! Cells are 2 x 2 device pixels with edges at even scene coordinates (the anchor rounded), so a
//! crop computes the same cells as the full scene. The grid covers the canvas plus one cell on
//! every side: the final pass reads one cell past the canvas edge. The prefix draws into it as a
//! [`Target`] with scale 2 and float cells (premultiplied RGBA, f32, one value per cell, at the
//! cell's centre; its 8-bit pixmap is only scratch for tiny-skia's fills and layer composites,
//! flushed onto the float cells in order with tiny-skia's lowp (8-bit) source-over, the
//! arithmetic resvg's canvas uses, since resvg draws through tiny-skia). Rounding: a flat,
//! unmasked blurred layer Fast merges straight onto the cells (`fast::merge_onto`) stays
//! unrounded until the final pass, except where a later 8-bit op is composited over it: the
//! flush rounds the cells under that op to 8 bits (`Target::flush`);
//! every other op (fills, and layers built in 8 bits and composited through the scratch: a
//! non-flat group at opacity under 1, a masked group, nested and outer-opacity groups) rounds in
//! the scratch and again at its flush, as today's path rounds it onto the canvas:
//! tiny-skia fills under a halved transform, Fast's grid layers merged at cell centres
//! (`fast::merge_onto`), group layers and masks on the same grid. A fill or layer that holds the
//! whole canvas holds the margin cells too ([`grow_fill`], [`layer_box`]): a crop sees the scene
//! there, and for the full scene that is what keeps the last pixels from leaning on empty cells.
//!
//! Content the grid meets at run time and cannot hold (a cut strip, a layer cut to the memory
//! budget) sets `Ctx::bail`, and the frame is drawn again as today.
//!
//! # The final pass
//!
//! Per output row ([`Upsampler`]): the cells sharpened by 0.115 per axis (`(1 + 2a) c - a (l +
//! r)`, which undoes most of the softening of cell averaging plus bilinear), then bilinear with
//! weights (3, 1) / 4 (the pixel centres sit a quarter of a cell from the nearest cell centre),
//! rounded to 8 bits. Then, per band, the suffix ops drawn with today's code (each op wholly
//! inside the band's pixmap, so it rasterises as on the whole canvas), the grain blitted, and the
//! rows handed to the sink: the PNG writer (`encode::SpeedPng`) or the output image.

use std::cell::Cell;

use crate::geom;

use crate::cmd::{ColorSpace, GroupOpts, Op, Paint, Region, Shape, Spread, decode};
use crate::draw;
use crate::effects;
use crate::fast;
use crate::layer::{self, Pool};
use crate::profile::{self, Stage};
use crate::render::{
    Bounds, Ctx, Draw, Error, External, Quality, Sink, Target, check, child_transform,
    content_bounds, draw_full, draw_ops, layer_limit, region_bounds,
};
use crate::simd::F4;
use crate::simd::fixed::{self, Pack, Q4};

/// Device pixels per cell side.
pub(crate) const STEP: u32 = 2;

/// Output rows per band of the final pass.
pub(crate) const BAND: usize = 32;

/// The tallest suffix op drawn per band (device rows, before antialiasing). Taller ones (a full
/// canvas fill, a big glow) send the suffix to a whole canvas.
pub(crate) const MAX_LEAF_ROWS: i64 = 96;

/// The sharpen applied per axis before bilinear upsampling (round 2, research section 3.A).
const SHARPEN: f32 = 0.115;

/// The least blur (device pixels) for a blurred group on the cells. Measured by
/// `tests/coarse_rule.rs` on float cells (bars opaque and translucent in three colours at group
/// opacities 0.5 to 1, a gradient with an ellipse and bars, colour matrices on the group, noise
/// inside it, linearRGB, a soft mask over it, a blurred group nested in it; with and without a
/// background; against resvg): at 12, 16 and 24 every case meets the bar wherever today's path
/// does, within 3 levels of max error and 1.5 dB; at 6 to 8 some miss by a few tenths of a point
/// within 2 levels, and masked content loses up to 1.9 dB.
pub const MIN_SIGMA: f32 = 12.0;

/// How a gradient may bend and still live on the cell grid: the largest change of slope at a
/// stop, in 8-bit levels per pixel, times the step over 8 (the interpolation error at a kink)
/// must stay under this many levels (research section 3.E).
const GRADIENT_LEVELS: f32 = 4.0;

/// How the coarse frame runs (for tests and measurements; `Auto` in production).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The plan as [`describe`] gives it.
    Auto,
    /// Never: today's Fast.
    Off,
    /// As `Every`, with the suffix always on a whole canvas (the `measure` feature only).
    #[cfg(feature = "measure")]
    Whole,
    /// As `Auto`, but every blur Fast puts on a grid counts as smooth, whatever its size, and
    /// noise layers go to the cells too (the `measure` feature only: to measure the limits).
    #[cfg(feature = "measure")]
    Every,
}

impl Mode {
    /// Whether the limits are lifted (`Every`, `Whole`).
    fn measuring(self) -> bool {
        #[cfg(feature = "measure")]
        {
            matches!(self, Mode::Every | Mode::Whole)
        }
        #[cfg(not(feature = "measure"))]
        {
            false
        }
    }

    /// Whether the suffix always goes on a whole canvas (`Whole`).
    fn whole(self) -> bool {
        #[cfg(feature = "measure")]
        {
            self == Mode::Whole
        }
        #[cfg(not(feature = "measure"))]
        {
            false
        }
    }
}

thread_local! {
    static MODE: Cell<Mode> = const { Cell::new(Mode::Auto) };
}

/// Choose how Fast's coarse frame runs on this thread.
pub fn set_mode(m: Mode) {
    MODE.set(m);
}

/// The mode on this thread.
pub fn mode() -> Mode {
    MODE.get()
}

/// How many noise layers' blob masks this thread has evaluated on a grid coarser than the
/// layers' shared one (`fast::mask_step` above their common step), so a test can check it
/// reaches that path (the `measure` feature only).
#[cfg(feature = "measure")]
pub fn coarse_masks() -> usize {
    crate::fast::COARSE_MASKS.get()
}

/// How the suffix (the ops after the prefix) is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Suffix {
    /// Per band, during the final pass.
    Bands,
    /// On a whole canvas made by the final pass.
    Whole,
}

/// A coarse frame: the first `prefix` of `ops` top-level ops on the cell grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    pub prefix: usize,
    pub ops: usize,
    pub suffix: Suffix,
}

/// The plan Fast makes for `cmds`, or `None` when it draws it as today.
pub fn describe(cmds: &[u8]) -> Result<Option<Plan>, Error> {
    describe_for(cmds, Quality::Fast)
}

/// The plan `quality` makes for `cmds`, or `None` when it draws it as today (always for Exact).
pub fn describe_for(cmds: &[u8], quality: Quality) -> Result<Option<Plan>, Error> {
    let scene = decode(cmds)?;
    let ctx = Ctx::new(
        quality,
        &[],
        scene.width,
        scene.height,
        (-scene.view_x, -scene.view_y),
    );
    let user = geom::Transform::from_translate(-scene.view_x, -scene.view_y);
    if ctx.quality != Draw::Fast {
        return Ok(None);
    }
    Ok(plan(&scene.ops, user, &ctx))
}

/// See the module docs.
pub(crate) fn plan(ops: &[Op], user: geom::Transform, ctx: &Ctx) -> Option<Plan> {
    planned(ops, user, ctx).map(|(p, _)| p)
}

/// [`plan`], with the suffix's band leaves when it is drawn per band.
fn planned<'a>(
    ops: &'a [Op],
    user: geom::Transform,
    ctx: &Ctx,
) -> Option<(Plan, Option<Vec<Leaf<'a>>>)> {
    let prefix = ops.iter().take_while(|op| smooth(op, user, ctx)).count();
    if !ops[..prefix].iter().any(blurred) {
        // Nothing blurred to save work on: fills alone draw about as fast at full resolution,
        // and exactly.
        return None;
    }
    let l = leaves(&ops[prefix..], user, ctx);
    let suffix = if l.is_some() {
        Suffix::Bands
    } else {
        Suffix::Whole
    };
    let p = Plan {
        prefix,
        ops: ops.len(),
        suffix,
    };
    Some((p, l))
}

/// Decode `cmds` and draw it into `sink`. Returns the canvas size.
///
/// With `window` (rows `y0..y1` of the canvas, `y0 < y1 <= height`; checked by the caller), only
/// those rows go to the sink, as rows `0..y1 - y0` of a `width` x `y1 - y0` image, and they are
/// exactly those rows of the whole frame: every decision is the whole frame's, and only work
/// that cannot reach them is skipped (the final pass's other rows, and the canvas cells and
/// layer composites the final pass does not read; see [`window_cells`]). The frames drawn as
/// today (Exact, and Fast or Turbo off the cell grid) are drawn whole and cut.
pub(crate) fn frame(
    cmds: &[u8],
    quality: Quality,
    externals: &[External],
    sink: &mut dyn Sink,
    window: Option<(u32, u32)>,
) -> Result<(u32, u32), Error> {
    let _p = profile::span(Stage::Other);
    let decode_span = profile::span(Stage::Decode);
    let scene = decode(cmds)?;
    let mut ctx = Ctx::new(
        quality,
        externals,
        scene.width,
        scene.height,
        (-scene.view_x, -scene.view_y),
    );
    ctx.window = window;
    check(&scene.ops, &ctx)?;
    drop(decode_span);
    let size = (scene.width, scene.height);
    let (y0, y1) = window.unwrap_or((0, scene.height));
    let user = geom::Transform::from_translate(-scene.view_x, -scene.view_y);
    let m = mode();
    let setup = profile::span(Stage::Setup);
    let plan = (ctx.quality == Draw::Fast && m != Mode::Off)
        .then(|| planned(&scene.ops, user, &ctx))
        .flatten();
    drop(setup);
    if let Some((p, l)) = plan {
        let mut pool = Pool::default();
        let cells = Cells::new(&ctx);
        if let Some(grid) = prefix(&scene.ops[..p.prefix], &cells, user, &ctx, &mut pool)? {
            sink.begin(size.0, y1 - y0)?;
            // A strip's cells are its window's rows of the grid (`window_cells`).
            let cells = match window_cells(&cells, window) {
                Some((r0, r1)) => Cells {
                    oy: cells.oy + (r0 * STEP) as i32,
                    gh: (r1 - r0) as usize,
                    ..cells
                },
                None => cells,
            };
            let up = Upsampler::new(&grid, &cells, &ctx);
            match l.filter(|_| !m.whole()) {
                Some(l) => bands(up, &l, &ctx, &mut pool, sink)?,
                None => {
                    let rest = &scene.ops[p.prefix..];
                    // The window's rows (`whole` draws only those).
                    sink.image(whole(up, rest, user, &ctx, &mut pool)?);
                }
            }
            return Ok(size);
        }
        // Content the grid cannot hold: today's frame, from a clean context.
        ctx.bail.set(false);
    }
    sink.begin(size.0, y1 - y0)?;
    let mut pool = Pool::default();
    // `draw_full` draws a strip's window only (its rows, at `oy = y0`).
    let rgba = draw_full(&scene.ops, user, &ctx, &mut pool)?;
    sink.image(rgba);
    Ok(size)
}

/// Device rows past a strip's own that the final pass reads cells for. Output row `y` reads cell
/// rows `k - 1..=k + 1` with `k = (y - oy) / 2` (the pair around its centre, `pair`), and Turbo's
/// and Fast's sharpen one more each way: `k - 2..=k + 2`. With `window_cells`' rounding down to
/// whole cells, 3 rows is the exact minimum above the first row (an even first row's cell
/// `k - 2` starts 4 rows up, which `(y0 - 3 - oy) / 2` still reaches); below the last row 2 would
/// do (`window_cells` adds the cell past it). 4 keeps one spare row.
const WINDOW_MARGIN: i64 = 4;

/// The rows of the canvas's cell grid (`cells`) the final pass reads for a strip's `window`
/// (device rows), or `None` for the whole frame (every row).
fn window_cells(cells: &Cells, window: Option<(u32, u32)>) -> Option<(u32, u32)> {
    let (y0, y1) = window?;
    let s = i64::from(STEP);
    let oy = i64::from(cells.oy);
    let lo = ((i64::from(y0) - WINDOW_MARGIN - oy).div_euclid(s)).max(0);
    let hi = ((i64::from(y1) + WINDOW_MARGIN - oy).div_euclid(s) + 1).min(cells.gh as i64);
    Some((lo as u32, hi.max(lo) as u32))
}

/// The cell grid of a canvas (see the module docs): `gw` x `gh` cells, cell (0, 0) from device
/// pixel (`ox`, `oy`). The anchor is rounded, so a crop whose view offset is a whole number of
/// pixels computes the same cells as the full scene; with a fractional offset the cells sit half
/// a pixel or less off the full render's, and the crop does not line up with it exactly (it is
/// still a coarse frame of its own view, held to the same bar).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cells {
    pub(crate) ox: i32,
    pub(crate) oy: i32,
    pub(crate) gw: usize,
    pub(crate) gh: usize,
}

impl Cells {
    pub(crate) fn new(ctx: &Ctx) -> Cells {
        let s = i64::from(STEP);
        let axis = |anchor: f32, len: u32| {
            let a = f64::from(anchor).round().clamp(-1e9, 1e9) as i64;
            // The cells holding pixel 0 and pixel len - 1, then one more each side.
            let k0 = (0 - a).div_euclid(s);
            let k1 = (i64::from(len) - 1 - a).div_euclid(s);
            ((a + (k0 - 1) * s) as i32, (k1 - k0 + 3) as usize)
        };
        let (ox, gw) = axis(ctx.anchor.0, ctx.width);
        let (oy, gh) = axis(ctx.anchor.1, ctx.height);
        Cells { ox, oy, gw, gh }
    }
}

/// The prefix drawn on the cell grid (float cells, premultiplied RGBA, 0..1), or `None` when it
/// met content the grid cannot hold.
fn prefix(
    ops: &[Op],
    cells: &Cells,
    user: geom::Transform,
    ctx: &Ctx,
    pool: &mut Pool,
) -> Result<Option<Vec<[f32; 4]>>, Error> {
    let mut scratch = pool.pixmap(cells.gw as u32, cells.gh as u32)?;
    // Filled by the first flush (see `Target::float`).
    let mut float = Vec::new();
    {
        let mut t = Target {
            pm: scratch.as_mut(),
            ox: cells.ox,
            oy: cells.oy,
            scale: STEP,
            float: Some(&mut float),
            rows: window_cells(cells, ctx.window),
            uncut: None,
        };
        draw_ops(ops, &mut t, user, ctx, pool)?;
        t.flush();
    }
    pool.give(scratch.take());
    if ctx.bail.get() {
        return Ok(None);
    }
    Ok(Some(float))
}

/// The final pass onto a whole canvas, then the suffix drawn on it as today.
fn whole(
    mut up: Upsampler,
    rest: &[Op],
    user: geom::Transform,
    ctx: &Ctx,
    pool: &mut Pool,
) -> Result<Vec<u8>, Error> {
    let w = ctx.width as usize;
    // A strip: the canvas is the window's rows and the guard rows around them, and the suffix's
    // layers are cut to the rows they feed, as in `draw_full` (`crate::render::window_cut`).
    let (w0, w1) = ctx.window.unwrap_or((0, ctx.height));
    ctx.cut.set(ctx.window.is_some());
    let guard = crate::render::STRIP_GUARD;
    let (y0, y1) = if ctx.window.is_some() {
        (w0.saturating_sub(guard), (w1 + guard).min(ctx.height))
    } else {
        (w0, w1)
    };
    let mut pixmap = geom::Pixmap::new(ctx.width, y1 - y0).ok_or(Error::Size)?;
    {
        let _p = profile::span(Stage::Upsample);
        // The window's rows only (the cells hold nothing right elsewhere); the rest stays clear.
        for (y, row) in pixmap
            .data_mut()
            .chunks_exact_mut(w * 4)
            .enumerate()
            .take((w1 - y0) as usize)
            .skip((w0 - y0) as usize)
        {
            up.row(y + y0 as usize, row);
        }
    }
    let mut t = Target {
        pm: pixmap.as_mut(),
        ox: 0,
        oy: y0 as i32,
        scale: 1,
        float: None,
        rows: ctx.window.map(|_| (w0 - y0, w1 - y0)),
        uncut: ctx.window.map(|_| (0, i64::from(ctx.height))),
    };
    match ctx.window {
        None => draw_ops(rest, &mut t, user, ctx, pool)?,
        Some(win) => window_ops(rest, &mut t, user, ctx, pool, win)?,
    }
    let rgba = pixmap.take();
    let stride = w * 4;
    Ok(rgba[(w0 - y0) as usize * stride..(w1 - y0) as usize * stride].to_vec())
}

/// A strip's suffix on the whole canvas (`whole`): the ops as `draw_ops` draws them, less the
/// fills and strokes that cannot touch the strip's rows `win` (each one's pixels are its own
/// blend, so the rows kept come out as the whole frame's), and a grain that blits (the bands'
/// condition) on those rows only. The ops kept between two dropped ones go to `draw_ops`
/// together, so any pair it merges (`draw::fill_pair`) is a pair in the whole frame too.
fn window_ops(
    ops: &[Op],
    tgt: &mut Target,
    user: geom::Transform,
    ctx: &Ctx,
    pool: &mut Pool,
    (w0, w1): (u32, u32),
) -> Result<(), Error> {
    let (w0, w1) = (i64::from(w0), i64::from(w1));
    let mut run = 0;
    for (i, op) in ops.iter().enumerate() {
        let skip = match op {
            Op::Fill { shape, opts, .. } | Op::Stroke { shape, opts, .. } => {
                let style = match op {
                    Op::Stroke { style, .. } => Some(style),
                    _ => None,
                };
                // As the bands bound a leaf: antialiasing reaches a pixel past the path; two
                // more for safety. No box: it draws nothing.
                leaf_bounds(shape, style, opts, user).is_none_or(|r| {
                    let r0 = (r.top().floor() as i64).saturating_sub(2);
                    let r1 = (r.bottom().ceil() as i64).saturating_add(2);
                    r1 <= w0 || r0 >= w1
                })
            }
            Op::Grain(g) => effects::grain_blits(g, user),
            _ => false,
        };
        if !skip {
            continue;
        }
        draw_ops(&ops[run..i], tgt, user, ctx, pool)?;
        run = i + 1;
        if let Op::Grain(g) = op {
            effects::grain_rows(g, tgt, user, ctx, pool, Some((w0, w1)))?;
        }
    }
    draw_ops(&ops[run..], tgt, user, ctx, pool)
}

/// A suffix op drawn per band: a fill or stroke (with the transform of the plain groups around
/// it) and the device rows it can touch, or a grain.
enum Leaf<'a> {
    Draw {
        op: &'a Op,
        user: geom::Transform,
        rows: (i64, i64),
    },
    Grain {
        opts: &'a crate::cmd::GrainOpts,
        user: geom::Transform,
    },
}

/// The suffix as band leaves in paint order, or `None` when an op in it cannot be drawn per band
/// (see the module docs).
fn leaves<'a>(ops: &'a [Op], user: geom::Transform, ctx: &Ctx) -> Option<Vec<Leaf<'a>>> {
    fn walk<'a>(ops: &'a [Op], user: geom::Transform, h: i64, out: &mut Vec<Leaf<'a>>) -> bool {
        for op in ops {
            match op {
                Op::Fill { shape, opts, .. } | Op::Stroke { shape, opts, .. } => {
                    let style = match op {
                        Op::Stroke { style, .. } => Some(style),
                        _ => None,
                    };
                    let Some(r) = leaf_bounds(shape, style, opts, user) else {
                        continue; // draws nothing
                    };
                    // Antialiasing reaches a pixel past the path; two more for safety.
                    let r0 = (r.top().floor() as i64).wrapping_sub(2);
                    let r1 = (r.bottom().ceil() as i64).wrapping_add(2);
                    if r1.wrapping_sub(r0) > MAX_LEAF_ROWS + 4 {
                        return false;
                    }
                    if r1 <= 0 || r0 >= h {
                        continue;
                    }
                    out.push(Leaf::Draw {
                        op,
                        user,
                        rows: (r0.max(0), r1.min(h)),
                    });
                }
                Op::Group {
                    opts,
                    mask: None,
                    children,
                } if draw::unit(opts.opacity) == 1.0
                    && opts.region.is_none()
                    && !layer::has_effects(opts) =>
                {
                    if !walk(children, child_transform(opts, user), h, out) {
                        return false;
                    }
                }
                Op::Group { opts, .. } if draw::unit(opts.opacity) == 0.0 => {}
                Op::Grain(g) => {
                    if !effects::grain_blits(g, user) {
                        return false;
                    }
                    out.push(Leaf::Grain { opts: g, user });
                }
                _ => return false,
            }
        }
        true
    }
    let mut out = Vec::new();
    walk(ops, user, i64::from(ctx.height), &mut out).then_some(out)
}

/// Whether `op` holds a blurred layer (noise layers, or a group with effects), the work the cells
/// save.
fn blurred(op: &Op) -> bool {
    match op {
        Op::NoiseLayers { .. } => true,
        Op::Group { opts, children, .. } => {
            layer::has_effects(opts) || children.iter().any(blurred)
        }
        _ => false,
    }
}

/// `draw::bounds`, without building the path for a rect or an ellipse (their control points
/// span their box). Conservative, like it.
fn leaf_bounds(
    shape: &Shape,
    style: Option<&crate::cmd::StrokeStyle>,
    opts: &crate::cmd::DrawOpts,
    user: geom::Transform,
) -> Option<geom::Rect> {
    let r = match *shape {
        Shape::Ellipse { cx, cy, rx, ry } if style.is_none() => {
            if rx <= 0.0 || ry <= 0.0 {
                return None;
            }
            geom::Rect::from_ltrb(cx - rx, cy - ry, cx + rx, cy + ry)?
        }
        _ => return draw::bounds(shape, style, opts, user),
    };
    let t = match &opts.transform {
        Some(m) => user.pre_concat(draw::transform(m)),
        None => user,
    };
    r.transform(t)
}

/// The final pass by bands: upsample the band's rows, draw the leaves that touch it, blit the
/// grain, hand the rows to `sink`.
fn bands(
    mut up: Upsampler,
    leaves: &[Leaf],
    ctx: &Ctx,
    pool: &mut Pool,
    sink: &mut dyn Sink,
) -> Result<(), Error> {
    let (w, h) = (ctx.width as usize, ctx.height as usize);
    let nb = h.div_ceil(BAND);
    // Each band's leaves, in paint order.
    let mut per: Vec<Vec<usize>> = vec![Vec::new(); nb];
    for (i, l) in leaves.iter().enumerate() {
        match l {
            Leaf::Draw { rows, .. } => {
                let (b0, b1) = (rows.0 as usize / BAND, (rows.1 as usize - 1) / BAND);
                for b in &mut per[b0..=b1.min(nb - 1)] {
                    b.push(i);
                }
            }
            Leaf::Grain { .. } => per.iter_mut().for_each(|b| b.push(i)),
        }
    }
    let stride = w * 4;
    let mut buf = pool.bytes(stride * (BAND + 2 * MAX_LEAF_ROWS as usize + 16).min(h))?;
    // A strip: only the bands that hold its rows, and only those rows upsampled and handed on
    // (as rows from 0). A band's pixmap and leaves are the whole frame's, so its rows are too.
    let (w0, w1) = ctx.window.map_or((0, h), |(a, b)| (a as usize, b as usize));
    for (bi, list) in per.iter().enumerate() {
        let (b0, b1) = (bi * BAND, ((bi + 1) * BAND).min(h));
        if b1 <= w0 || b0 >= w1 {
            continue;
        }
        let (y0, y1) = (b0.max(w0), b1.min(w1));
        // The band's pixmap holds every row its leaves can touch, so none is cut at its edges.
        let (mut e0, mut e1) = (b0 as i64, b1 as i64);
        for &i in list {
            if let Leaf::Draw { rows, .. } = &leaves[i] {
                e0 = e0.min(rows.0);
                e1 = e1.max(rows.1);
            }
        }
        let rows = (e1 - e0) as usize;
        if buf.len() < rows * stride {
            buf.resize(rows * stride, 0);
        }
        let data = &mut buf[..rows * stride];
        {
            let _p = profile::span(Stage::Upsample);
            for y in y0..y1 {
                let at = (y - e0 as usize) * stride;
                up.row(y, &mut data[at..at + stride]);
            }
        }
        let pm = geom::PixmapMut::from_bytes(data, ctx.width, rows as u32).ok_or(Error::Size)?;
        let mut t = Target {
            pm,
            ox: 0,
            oy: e0 as i32,
            scale: 1,
            float: None,
            rows: None,
            uncut: None,
        };
        for &i in list {
            match &leaves[i] {
                Leaf::Draw { op, user, .. } => {
                    let local = t.local(*user);
                    match op {
                        Op::Fill { shape, paint, opts } => {
                            draw::fill(&mut t.pm, shape, paint, opts, local)
                        }
                        Op::Stroke {
                            shape,
                            paint,
                            style,
                            opts,
                        } => draw::stroke(&mut t.pm, shape, paint, style, opts, local),
                        _ => {}
                    }
                }
                Leaf::Grain { opts, user } => effects::grain_rows(
                    opts,
                    &mut t,
                    *user,
                    ctx,
                    pool,
                    Some((b0 as i64, b1 as i64)),
                )?,
            }
        }
        for y in y0..y1 {
            let at = (y - e0 as usize) * stride;
            sink.row(y - w0, &buf[at..at + stride]);
        }
    }
    pool.give(buf);
    Ok(())
}

/// The final pass's upsampling (see the module docs), one output row at a time, top to bottom.
/// The sharpened cell rows it needs are made once each and kept in two small rings.
pub(crate) struct Upsampler<'a> {
    /// Float cells, premultiplied RGBA, 0..1.
    cells: &'a [[f32; 4]],
    gw: usize,
    gh: usize,
    ox: i64,
    oy: i64,
    width: usize,
    /// Cell rows sharpened along x, by row index modulo 3.
    hx: [(usize, Vec<F4>); 3],
    /// Cell rows sharpened along both axes, by row index modulo 2.
    hs: [(usize, Vec<F4>); 2],
    /// Turbo: the final pass in 16-bit fixed point ([`Upsampler::row_q`]).
    turbo: bool,
    /// Turbo: `hs` in [`fixed::Q`]ths of a level, by row index modulo 2.
    hq: [(usize, Vec<Q4>); 2],
}

impl<'a> Upsampler<'a> {
    /// Over `cells`' grid (float, premultiplied RGBA, 0..1, `gw` x `gh`) for `ctx`'s canvas.
    pub(crate) fn new(cells: &'a [[f32; 4]], g: &Cells, ctx: &Ctx) -> Upsampler<'a> {
        Self::with(cells, g, ctx.width as usize, ctx.turbo)
    }

    /// `turbo`: the final pass in fixed point ([`Upsampler::row_q`]).
    fn with(cells: &'a [[f32; 4]], g: &Cells, width: usize, turbo: bool) -> Upsampler<'a> {
        // Fast's rows, or Turbo's; empty otherwise.
        let (f, q) = if turbo {
            (0, fixed::row_len(g.gw))
        } else {
            (g.gw, 0)
        };
        let row = || (usize::MAX, vec![F4::splat(0.0); f]);
        let qrow = || (usize::MAX, vec![[0; 4]; q]);
        Upsampler {
            turbo,
            hq: [qrow(), qrow()],
            cells,
            gw: g.gw,
            gh: g.gh,
            ox: i64::from(g.ox),
            oy: i64::from(g.oy),
            width,
            hx: [row(), row(), row()],
            hs: [row(), row()],
        }
    }

    /// Cell row `j` sharpened along x into ring slot `j % 3`.
    fn sharpen_x(&mut self, j: usize) {
        let slot = &mut self.hx[j % 3];
        if slot.0 == j {
            return;
        }
        slot.0 = j;
        let px = &self.cells[j * self.gw..(j + 1) * self.gw];
        let (c0, a) = (F4::splat(1.0 + 2.0 * SHARPEN), F4::splat(SHARPEN));
        // In 8-bit units, as the output is packed. Each cell is loaded once and slides from the
        // right neighbour to the centre to the left one; the ends repeat.
        let at = |k: &[f32; 4]| F4::load(k).mul(F4::splat(255.0));
        let (mut l, mut c) = (at(&px[0]), at(&px[0]));
        let (body, last) = slot.1.split_at_mut(self.gw - 1);
        for (o, r) in body.iter_mut().zip(&px[1..]) {
            let r = at(r);
            *o = c.mul(c0).sub(l.add(r).mul(a));
            (l, c) = (c, r);
        }
        // The last cell is its own right neighbour.
        last[0] = c.mul(c0).sub(l.add(c).mul(a));
    }

    /// Cell row `j` sharpened along both axes into ring slot `j % 2`.
    fn sharpen(&mut self, j: usize) {
        if self.hs[j % 2].0 == j {
            return;
        }
        let (up, down) = (j.saturating_sub(1), (j + 1).min(self.gh - 1));
        for k in [up, j, down] {
            self.sharpen_x(k);
        }
        let (c0, a) = (F4::splat(1.0 + 2.0 * SHARPEN), F4::splat(SHARPEN));
        let (u, c, d) = (&self.hx[up % 3].1, &self.hx[j % 3].1, &self.hx[down % 3].1);
        let slot = &mut self.hs[j % 2];
        slot.0 = j;
        for (((o, c), u), d) in slot.1.iter_mut().zip(c).zip(u).zip(d) {
            *o = c.mul(c0).sub(u.add(*d).mul(a));
        }
    }

    /// Turbo: cell row `j` sharpened in one pass, `(1 + 4a) c - a (l + r + u + d)` (the
    /// separable sharpen of [`Upsampler::sharpen`] less its corner terms, `a^2` of each corner,
    /// which moved no bench scene by more than 0.01 dB), in 8-bit levels times [`fixed::Q`],
    /// rounded to [`fixed::Q`]ths of a level into ring slot `j % 2`. The edges repeat, as there.
    fn sharpen_q(&mut self, j: usize) {
        if self.hq[j % 2].0 == j {
            return;
        }
        let (gw, gh) = (self.gw, self.gh);
        let row = |k: usize| &self.cells[k * gw..(k + 1) * gw];
        let (u, c, d) = (row(j.saturating_sub(1)), row(j), row((j + 1).min(gh - 1)));
        let k = 255.0 * fixed::Q;
        let (c0, a) = (F4::splat((1.0 + 4.0 * SHARPEN) * k), F4::splat(SHARPEN * k));
        let at = |p: &[f32; 4]| F4::load(p);
        let s = |l: F4, c: F4, r: F4, u: &[f32; 4], d: &[f32; 4]| {
            c.mul(c0).sub(l.add(r).add(at(u).add(at(d))).mul(a))
        };
        let slot = &mut self.hq[j % 2];
        slot.0 = j;
        // Two cells at a time while both have a right neighbour; each cell is loaded once and
        // slides from the right neighbour to the centre to the left one.
        let (o2, _) = slot.1.as_chunks_mut::<2>();
        let (u2, _) = u.as_chunks::<2>();
        let (d2, _) = d.as_chunks::<2>();
        let (n2, _) = c[1..].as_chunks::<2>();
        let (mut l, mut m) = (at(&c[0]), at(&c[0]));
        let mut done = 0;
        for (((o, u), d), n) in o2.iter_mut().zip(u2).zip(d2).zip(n2) {
            let (r1, r2) = (at(&n[0]), at(&n[1]));
            *o = fixed::quant2(s(l, m, r1, &u[0], &d[0]), s(m, r1, r2, &u[1], &d[1]));
            (l, m) = (r1, r2);
            done += 2;
        }
        // The last one or two (the last cell is its own right neighbour).
        for i in done..gw {
            let (l, r) = (at(&c[i.saturating_sub(1)]), at(&c[(i + 1).min(gw - 1)]));
            let v = s(l, at(&c[i]), r, &u[i], &d[i]);
            slot.1[i] = fixed::quant2(v, v)[0];
        }
    }

    /// Turbo's output row `y`: [`Upsampler::row`]'s weights in 16-bit fixed point (the sharpened
    /// cells in 16ths of a level, mixed along y and rounded, then along x, rounded to 8 bits),
    /// eight channels at a time where `row` does four. Within a level of `row`, a sixteenth of a
    /// level or less before the last rounding.
    fn row_q(&mut self, y: usize, out: &mut [u8]) {
        let (ka, kb, wa, _) = pair(y as i64 - self.oy);
        self.sharpen_q(ka);
        self.sharpen_q(kb);
        let (a, b) = (&self.hq[ka % 2].1, &self.hq[kb % 2].1);
        // The nearer cell row weighs 3/4.
        let (light, heavy) = if wa < 0.5 { (a, b) } else { (b, a) };
        fixed::upsample_rows(
            light,
            heavy,
            (-self.ox) as usize,
            &mut out[..self.width * 4],
        );
    }

    /// Output row `y` (device) into `out` (`width` premultiplied RGBA8 pixels).
    pub(crate) fn row(&mut self, y: usize, out: &mut [u8]) {
        if self.turbo {
            return self.row_q(y, out);
        }
        // The pixel centre sits a quarter cell from the nearer cell centre: weights (3, 1) / 4.
        let (ka, kb, wa, wb) = pair(y as i64 - self.oy);
        self.sharpen(ka);
        self.sharpen(kb);
        let (a, b) = (&self.hs[ka % 2].1, &self.hs[kb % 2].1);
        let (wa, wb) = (F4::splat(wa), F4::splat(wb));
        let (q1, q3) = (F4::splat(0.25), F4::splat(0.75));
        // Cell `k`'s row along y times 1/4 and 3/4: the two terms every pixel sums. Made once
        // per cell, as the pixels go left to right.
        let vab = |a: F4, b: F4| {
            let v = a.mul(wa).add(b.mul(wb));
            (v.mul(q1), v.mul(q3))
        };
        let v = |k: usize| vab(a[k], b[k]);
        // Pixel `d` device pixels past the grid's origin, in cell `k = d / 2`: `v[k - 1] / 4 +
        // 3 v[k] / 4` when `d` is even, `3 v[k] / 4 + v[k + 1] / 4` when odd.
        let even = |p: (F4, F4), c: (F4, F4)| p.0.add(c.1);
        let odd = |c: (F4, F4), n: (F4, F4)| c.1.add(n.0);
        let d0 = (-self.ox) as usize;
        let k0 = d0 >> 1;
        let out = &mut out[..self.width * 4];
        let (o16, rest) = out.as_chunks_mut::<16>();
        // Four pixels at a time, two cells further each: the cells they read are `v[k - 1]`
        // to `v[k + 2]` (`d` even) or `v[k]` to `v[k + 2]` (`d` odd), the last two read again
        // by the next four. Each pixel's colour is kept at most its alpha (`Pack::premul`, and
        // `pack4_premul` for the last few): the sharpen overshoots at soft edges, and on a
        // transparent canvas that can lift a colour above its alpha, which is not
        // premultiplied RGBA, as the output image promises and the ops drawn after it assume.
        let pack = Pack::new();
        let (mut p, mut c) = (v(k0 - 1), v(k0));
        // The two new cells of each four pixels, `k + 1` and `k + 2`.
        let n = o16.len() * 2;
        let (an, bn) = (&a[k0 + 1..][..n], &b[k0 + 1..][..n]);
        for ((o, an), bn) in o16
            .iter_mut()
            .zip(an.as_chunks::<2>().0)
            .zip(bn.as_chunks::<2>().0)
        {
            let (n1, n2) = (vab(an[0], bn[0]), vab(an[1], bn[1]));
            *o = pack.premul(if d0 & 1 == 0 {
                [even(p, c), odd(c, n1), even(c, n1), odd(n1, n2)]
            } else {
                [odd(c, n1), even(c, n1), odd(n1, n2), even(n1, n2)]
            });
            (p, c) = (n1, n2);
        }
        let done = o16.len() * 4;
        for (i, o) in rest.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let d = d0 + done + i;
            let k = d >> 1;
            let px = if d & 1 == 0 {
                even(v(k - 1), v(k))
            } else {
                odd(v(k), v(k + 1))
            };
            o.copy_from_slice(&F4::pack4_premul([px; 4])[..4]);
        }
    }
}

/// For the pixel `d` device pixels past the grid's origin along an axis: the two cells around
/// its centre and their weights.
fn pair(d: i64) -> (usize, usize, f32, f32) {
    let k = (d >> 1) as usize;
    if d & 1 == 0 {
        (k - 1, k, 0.25, 0.75)
    } else {
        (k, k + 1, 0.75, 0.25)
    }
}

/// The layer box for a group drawn on `tgt`: `b` itself on a full-resolution target; on a cell
/// grid, `b` grown to whole cells, and to the whole target when it holds the canvas (a layer
/// that holds the canvas holds the grid's margin cells too).
pub(crate) fn layer_box(tgt: &Target, b: Bounds, ctx: &Ctx) -> Bounds {
    if tgt.scale == 1 {
        return b;
    }
    let (w, h) = (i64::from(ctx.width), i64::from(ctx.height));
    let b = if b.x0 <= 0 && b.y0 <= 0 && b.x1 >= w && b.y1 >= h {
        let e = extent(tgt);
        Bounds {
            x0: b.x0.min(e.x0),
            y0: b.y0.min(e.y0),
            x1: b.x1.max(e.x1),
            y1: b.y1.max(e.y1),
        }
    } else {
        b
    };
    tgt.cells(b)
}

/// The device box a target covers.
fn extent(tgt: &Target) -> Bounds {
    let s = i64::from(tgt.scale);
    let (x0, y0) = (i64::from(tgt.ox), i64::from(tgt.oy));
    Bounds {
        x0,
        y0,
        x1: x0 + i64::from(tgt.pm.width()) * s,
        y1: y0 + i64::from(tgt.pm.height()) * s,
    }
}

/// On a cell grid, a square-cornered rect that covers the canvas, grown to cover the grid's
/// margin cells too (see the module docs); `None` for any other shape or target.
pub(crate) fn grow_fill(
    shape: &Shape,
    opts_transform: Option<&crate::cmd::Matrix>,
    user: geom::Transform,
    tgt: &Target,
    ctx: &Ctx,
) -> Option<Shape> {
    if tgt.scale == 1 {
        return None;
    }
    let t = match opts_transform {
        Some(m) => user.pre_concat(draw::transform(m)),
        None => user,
    };
    let d = covering_rect(shape, t, ctx)?;
    let e = extent(tgt);
    let (x0, y0) = (d.left().min(e.x0 as f32), d.top().min(e.y0 as f32));
    let (x1, y1) = (d.right().max(e.x1 as f32), d.bottom().max(e.y1 as f32));
    // Back to the shape's space (an axis-aligned transform).
    let inv = t.invert()?;
    let mut p = [geom::Point::from_xy(x0, y0), geom::Point::from_xy(x1, y1)];
    inv.map_points(&mut p);
    let (ux0, ux1) = (p[0].x.min(p[1].x), p[0].x.max(p[1].x));
    let (uy0, uy1) = (p[0].y.min(p[1].y), p[0].y.max(p[1].y));
    Some(Shape::Rect {
        x: ux0,
        y: uy0,
        w: ux1 - ux0,
        h: uy1 - uy0,
        rx: 0.0,
    })
}

/// The device rect of `shape` under `t` when it is a square-cornered rect, `t` keeps it
/// axis-aligned, and it covers the canvas.
fn covering_rect(shape: &Shape, t: geom::Transform, ctx: &Ctx) -> Option<geom::Rect> {
    let Shape::Rect { x, y, w, h, rx } = *shape else {
        return None;
    };
    if rx != 0.0 || t.kx != 0.0 || t.ky != 0.0 || w <= 0.0 || h <= 0.0 {
        return None;
    }
    let d = geom::Rect::from_xywh(x, y, w, h)?.transform(t)?;
    let covers = d.left() <= 0.0
        && d.top() <= 0.0
        && d.right() >= ctx.width as f32
        && d.bottom() >= ctx.height as f32;
    covers.then_some(d)
}

/// Whether `op` can be composited on the cell grid within the bar (see the module docs).
pub(crate) fn smooth(op: &Op, user: geom::Transform, ctx: &Ctx) -> bool {
    match op {
        Op::Fill { shape, paint, opts } => {
            let t = match &opts.transform {
                Some(m) => user.pre_concat(draw::transform(m)),
                None => user,
            };
            let opacity = draw::unit(opts.opacity);
            if opacity == 0.0 {
                return true;
            }
            let covers = covering_rect(shape, t, ctx).is_some();
            match paint {
                Paint::Solid(_) => covers,
                Paint::Linear { .. } | Paint::Radial { .. } => {
                    gentle(paint, t, opacity) && (covers || fades_inside(shape, paint))
                }
            }
        }
        Op::Stroke { .. } | Op::Grain(_) | Op::Tile { .. } | Op::External { .. } => false,
        Op::Group {
            opts,
            mask,
            children,
        } => {
            if draw::unit(opts.opacity) == 0.0 {
                return true;
            }
            let inner = child_transform(opts, user);
            let mask_ok = mask
                .as_deref()
                .is_none_or(|m| m.iter().all(|o| smooth(o, user, ctx)));
            if layer::has_effects(opts) {
                // On Fast's own grid; the children are drawn there, whatever they are.
                return mask_ok
                    && admits(opts.blur)
                    && fast::coarse(opts, children, false)
                    && group_uncut(opts, children, user, ctx);
            }
            let holds = opts.region.is_none_or(|r| {
                region_bounds(r, user).is_none_or(|b| {
                    b.x0 <= 0
                        && b.y0 <= 0
                        && b.x1 >= i64::from(ctx.width)
                        && b.y1 >= i64::from(ctx.height)
                })
            });
            mask_ok && holds && children.iter().all(|o| smooth(o, inner, ctx))
        }
        Op::NoiseLayers { opts, shape } => {
            if draw::unit(opts.opacity) == 0.0 || opts.layers.is_empty() || shape.is_empty() {
                return true;
            }
            // In linearRGB the 8-bit conversion of dark colours makes steps a pixel wide.
            if opts.color_space != ColorSpace::Srgb {
                return false;
            }
            let all_grid = noise_on_cells(ctx)
                && opts
                    .layers
                    .iter()
                    .all(|l| l.blur >= crate::blur::MIN_SIGMA && fast::step(l.blur) > 1);
            let Some(b) =
                region_bounds(opts.region, user).and_then(|b| b.intersect(layer_limit(ctx)))
            else {
                return true;
            };
            let blur = opts.layers.iter().map(|l| l.blur).fold(0.0f32, f32::max);
            all_grid
                && !fast::too_narrow(opts, b)
                && region_holds(opts.region, shape, blur, user, ctx)
        }
    }
}

/// Whether a blurred group's layer blurred by `sigma` (device pixels) is held by the cells.
fn admits(sigma: f32) -> bool {
    let min = if mode().measuring() {
        crate::blur::MIN_SIGMA
    } else {
        MIN_SIGMA
    };
    sigma >= min
}

/// Whether noise layers go to the cells: in Fast never (unless measuring), in Turbo always
/// (when every layer is on Fast's grid and the region leaves no hard edge, as checked by the
/// caller). Over the sweep in `tests/coarse_rule.rs` on float cells (eight colour matrices,
/// gains 2 to 20, cuts, opacities, base frequencies 0.003 to 0.04, one or two sources, one or
/// four layers, blurs 2 to 24) no blur limit kept the cells within the bar wherever today's path
/// meets it: a two-channel gain-2 layer at blur 16 read 94.990% within 2 against today's
/// 95.026%, and gain 4 (the nebula's) failed up to blur 5. Turbo takes that loss on purpose
/// (owner decision, Task 11 round 4); its guard is the caller's parity checks against resvg.
fn noise_on_cells(ctx: &Ctx) -> bool {
    ctx.turbo || mode().measuring()
}

/// A blurred group's region cuts nothing the grid cannot place. Fast cuts strips at full
/// resolution where the region's edge cuts the content itself (`fast::cut_strips`): so either no
/// region (the layer holds its content plus the blur's reach), a blur so wide that Fast makes no
/// strips (`fast::STRIP_MAX_SIGMA`), or, per side, the content stops a grid cell short of the
/// region's edge or the edge is three sigma past the canvas. (The blur's own falloff at the edge
/// is on Fast's grid already.) A strip that is made anyway sends the frame back to today's.
fn group_uncut(opts: &GroupOpts, children: &[Op], user: geom::Transform, ctx: &Ctx) -> bool {
    match opts.region {
        None => true,
        Some(_) if opts.blur >= fast::STRIP_MAX_SIGMA => true,
        Some(r) => {
            let Some(b) = region_bounds(r, user) else {
                return true;
            };
            let Some(c) = tight_bounds(children, user, ctx) else {
                return true;
            };
            let gap = fast::step(opts.blur) as f32;
            let past = 3.0 * opts.blur;
            let (w, h) = (ctx.width as f32, ctx.height as f32);
            (b.x0 as f32 <= -past || c.left() >= b.x0 as f32 + gap)
                && (b.y0 as f32 <= -past || c.top() >= b.y0 as f32 + gap)
                && (b.x1 as f32 >= w + past || c.right() <= b.x1 as f32 - gap)
                && (b.y1 as f32 >= h + past || c.bottom() <= b.y1 as f32 - gap)
        }
    }
}

/// Whether a noise region leaves no hard edge on the canvas. Per side, one of:
///
/// - everything `content` draws, grown by three sigma, stays inside it (nothing is cut);
/// - the region edge is the canvas edge (Seedwall clamps its gas region to the canvas): resvg's
///   falloff there is placed per cell through Fast's edge profile (`fast::normalise_edges`), and
///   the cut itself is off the canvas;
/// - the region edge is past the canvas edge by the blur's whole reach, so neither the cut nor
///   its falloff reaches the canvas.
///
/// A region edge just past the canvas edge is none of these: a crop of a scene whose region cuts
/// content inside the full canvas would put the gas on the grid while the full scene keeps it at
/// full resolution, and the two would not line up (the crop test measured 2 levels).
fn region_holds(r: Region, content: &[Op], blur: f32, user: geom::Transform, ctx: &Ctx) -> bool {
    let Some(b) = region_bounds(r, user) else {
        return true; // draws nothing
    };
    let (w, h) = (i64::from(ctx.width), i64::from(ctx.height));
    let reach = 3.0 * blur;
    let past = i64::from(layer::effect_margin(&GroupOpts {
        blur,
        ..GroupOpts::default()
    }));
    let Some(c) = tight_bounds(content, user, ctx) else {
        return true;
    };
    let lo = |e: i64| e == 0 || e <= -past;
    let hi = |e: i64, n: i64| e == n || e >= n + past;
    (lo(b.x0) || c.left() - reach >= b.x0 as f32)
        && (lo(b.y0) || c.top() - reach >= b.y0 as f32)
        && (hi(b.x1, w) || c.right() + reach <= b.x1 as f32)
        && (hi(b.y1, h) || c.bottom() + reach <= b.y1 as f32)
}

/// Like `render::content_bounds`, but an ellipse fill is bounded by the circle of its largest
/// radius around its transformed centre (control points overshoot a rotated ellipse by about
/// 14%, which wrongly cut nebula gas regions in round 2).
fn tight_bounds(ops: &[Op], user: geom::Transform, ctx: &Ctx) -> Option<geom::Rect> {
    let mut acc: Option<geom::Rect> = None;
    for op in ops {
        let r = match op {
            Op::Fill {
                shape: Shape::Ellipse { cx, cy, rx, ry },
                opts,
                ..
            } => {
                let t = match &opts.transform {
                    Some(m) => user.pre_concat(draw::transform(m)),
                    None => user,
                };
                let mut p = [geom::Point::from_xy(*cx, *cy)];
                t.map_points(&mut p);
                let r = rx.abs().max(ry.abs()) * stretch(t).1;
                geom::Rect::from_ltrb(p[0].x - r, p[0].y - r, p[0].x + r, p[0].y + r)
            }
            other => content_bounds(std::slice::from_ref(other), user, ctx),
        };
        if let Some(r) = r {
            acc = Some(match acc {
                Some(a) => a.join(&r).unwrap_or(a),
                None => r,
            });
        }
    }
    acc
}

/// The smallest and largest stretch (singular values) of `t`'s linear part.
fn stretch(t: geom::Transform) -> (f32, f32) {
    let (a, b, c, d) = (t.sx, t.ky, t.kx, t.sy);
    let ss = a * a + b * b + c * c + d * d;
    let det = (a * d - b * c).abs();
    let root = (ss * ss - 4.0 * det * det).max(0.0).sqrt();
    (
        ((ss - root) / 2.0).max(0.0).sqrt(),
        ((ss + root) / 2.0).max(0.0).sqrt(),
    )
}

/// Whether a gradient paint bends gently enough for the cell grid (see [`GRADIENT_LEVELS`]):
/// pad spread, a radial gradient centred on its focus, and at every stop (and at a radial
/// gradient's centre, where the slope turns around) a change of slope of at most
/// `8 GRADIENT_LEVELS / STEP` levels per device pixel.
fn gentle(paint: &Paint, t: geom::Transform, opacity: f32) -> bool {
    match paint {
        Paint::Solid(_) => true,
        _ => kink(paint, t, opacity, 0..4)
            .is_some_and(|kink| kink * STEP as f32 / 8.0 <= GRADIENT_LEVELS),
    }
}

/// The largest change of slope of a gradient paint drawn under `t` with `opacity`, in 8-bit
/// levels per device pixel, over the premultiplied channels `channels` (0 to 3, alpha last): at
/// every stop, and at a radial gradient's centre, where the slope turns around (twice the first
/// segment's). `None` when the paint is not a gradient that bends only there: a spread other than
/// pad, a radial gradient off its focus, a hard step between two stops, or a degenerate
/// transform. `Some(0.0)` for pad with no stops (nothing drawn).
pub(crate) fn kink(
    paint: &Paint,
    t: geom::Transform,
    opacity: f32,
    channels: std::ops::Range<usize>,
) -> Option<f32> {
    let (stops, spread, pt, radial) = match paint {
        Paint::Linear {
            x1,
            y1,
            x2,
            y2,
            spread,
            transform,
            stops,
        } => {
            let len = (x2 - x1).hypot(y2 - y1);
            (stops, *spread, (transform, len), false)
        }
        Paint::Radial {
            cx,
            cy,
            r,
            fx,
            fy,
            spread,
            transform,
            stops,
        } => {
            if fx != cx || fy != cy {
                return None;
            }
            (stops, *spread, (transform, *r), true)
        }
        Paint::Solid(_) => return None,
    };
    if spread != Spread::Pad {
        return None;
    }
    if stops.is_empty() {
        return Some(0.0);
    }
    // Device pixels per gradient unit: the smallest stretch of the paint's full transform.
    let full = match pt.0 {
        Some(m) => t.pre_concat(draw::transform(m)),
        None => t,
    };
    let px = pt.1 * stretch(full).0;
    if !(px.is_finite() && px > 0.0) {
        return None;
    }
    let level = |s: &crate::cmd::Stop| {
        let a = draw::unit(s.color[3]) * opacity;
        [
            draw::unit(s.color[0]) * a * 255.0,
            draw::unit(s.color[1]) * a * 255.0,
            draw::unit(s.color[2]) * a * 255.0,
            a * 255.0,
        ]
    };
    // Per segment between stops, the slope per channel in levels per pixel.
    let mut slopes: Vec<[f32; 4]> = vec![[0.0; 4]];
    let mut prev = (draw::unit(stops[0].offset), level(&stops[0]));
    for s in &stops[1..] {
        let t1 = draw::unit(s.offset).max(prev.0);
        let c1 = level(s);
        let dt = (t1 - prev.0) * px;
        if dt <= 0.0 {
            if c1.iter().zip(&prev.1).any(|(x, y)| (x - y).abs() > 0.5) {
                return None; // a hard step
            }
        } else {
            slopes.push(std::array::from_fn(|k| (c1[k] - prev.1[k]) / dt));
        }
        prev = (t1, c1);
    }
    slopes.push([0.0; 4]);
    let mut kink = slopes
        .windows(2)
        .map(|w| {
            channels
                .clone()
                .map(|k| (w[1][k] - w[0][k]).abs())
                .fold(0.0f32, f32::max)
        })
        .fold(0.0f32, f32::max);
    if radial && draw::unit(stops[0].offset) == 0.0 {
        // At the centre the slope turns around: twice the first segment's.
        let s0 = slopes.get(1).copied().unwrap_or([0.0; 4]);
        kink = kink.max(channels.map(|k| 2.0 * s0[k].abs()).fold(0.0f32, f32::max));
    }
    Some(kink)
}

/// Whether a radial paint is transparent all along `shape`'s edge (an ellipse): its last stop
/// is transparent and every edge point lies at or past that stop. Then the shape's edge does
/// not show, and the fill is as smooth as its gradient.
pub(crate) fn fades_inside(shape: &Shape, paint: &Paint) -> bool {
    let (
        Shape::Ellipse { cx, cy, rx, ry },
        Paint::Radial {
            cx: gx,
            cy: gy,
            r,
            transform,
            stops,
            ..
        },
    ) = (shape, paint)
    else {
        return false;
    };
    let Some(last) = stops.last() else {
        return true;
    };
    if last.color[3] > 0.0 || *r <= 0.0 {
        return false;
    }
    let to_grad = match transform {
        Some(m) => match draw::transform(m).invert() {
            Some(i) => i,
            None => return false,
        },
        None => geom::Transform::identity(),
    };
    let reach = draw::unit(last.offset) * r;
    const N: usize = 64;
    (0..N).all(|i| {
        let a = i as f32 / N as f32 * std::f32::consts::TAU;
        let mut p = [geom::Point::from_xy(cx + rx * a.cos(), cy + ry * a.sin())];
        to_grad.map_points(&mut p);
        (p[0].x - gx).hypot(p[0].y - gy) >= reach * (1.0 - 1e-3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The final pass by the book, in f64: clamp-extend, sharpen each axis (Turbo: the
    /// one-pass five-point sharpen), bilinear at the quarter phases, round half to even.
    fn reference(cells: &[u8], g: &Cells, w: usize, h: usize, turbo: bool) -> Vec<u8> {
        let (gw, gh) = (g.gw, g.gh);
        let at = |i: i64, j: i64, c: usize| {
            let i = i.clamp(0, gw as i64 - 1) as usize;
            let j = j.clamp(0, gh as i64 - 1) as usize;
            f64::from(cells[(j * gw + i) * 4 + c])
        };
        let a = f64::from(SHARPEN);
        let sx = |i: i64, j: i64, c: usize| {
            (1.0 + 2.0 * a) * at(i, j, c) - a * (at(i - 1, j, c) + at(i + 1, j, c))
        };
        let s = |i: i64, j: i64, c: usize| {
            let j0 = (j - 1).max(0);
            let j2 = (j + 1).min(gh as i64 - 1);
            if turbo {
                (1.0 + 4.0 * a) * at(i, j, c)
                    - a * (at(i - 1, j, c) + at(i + 1, j, c) + at(i, j0, c) + at(i, j2, c))
            } else {
                (1.0 + 2.0 * a) * sx(i, j, c) - a * (sx(i, j0, c) + sx(i, j2, c))
            }
        };
        let mut out = vec![0u8; w * h * 4];
        for y in 0..h {
            let (ja, jb, wa, wb) = pair(y as i64 - i64::from(g.oy));
            for x in 0..w {
                let (ia, ib, va, vb) = pair(x as i64 - i64::from(g.ox));
                for c in 0..4 {
                    let col = |i: usize| {
                        f64::from(wa) * s(i as i64, ja as i64, c)
                            + f64::from(wb) * s(i as i64, jb as i64, c)
                    };
                    let v = f64::from(va) * col(ia) + f64::from(vb) * col(ib);
                    out[(y * w + x) * 4 + c] = v.round_ties_even().clamp(0.0, 255.0) as u8;
                }
            }
        }
        // Colour at most alpha (premultiplied output).
        for p in out.as_chunks_mut::<4>().0 {
            for c in 0..3 {
                p[c] = p[c].min(p[3]);
            }
        }
        out
    }

    /// 8-bit cells as float cells.
    fn float(c: &[u8]) -> Vec<[f32; 4]> {
        c.as_chunks::<4>()
            .0
            .iter()
            .map(|p| p.map(|v| f32::from(v) / 255.0))
            .collect()
    }

    fn noise(n: usize, seed: u32) -> Vec<u8> {
        let mut s = seed | 1;
        (0..n)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                (s >> 24) as u8
            })
            .collect()
    }

    /// The final pass against the by-the-book reference: random cells (the worst case for the
    /// sharpen's overshoot and the saturation) and a smooth field, at both phases of the grid.
    #[test]
    fn final_pass_matches_the_scalar_reference() {
        for (w, h, anchor) in [
            (37usize, 23usize, (0.0, 0.0)),
            (64, 41, (-7.0, 3.0)),
            (5, 3, (1.0, 1.0)),
        ] {
            let ctx = Ctx::new(Quality::Fast, &[], w as u32, h as u32, anchor);
            let g = Cells::new(&ctx);
            assert!(
                g.ox <= -2 && g.oy <= -2 && g.ox >= -3 && g.oy >= -3,
                "{g:?}"
            );
            for cells in [
                noise(g.gw * g.gh * 4, 7 + w as u32),
                (0..g.gw * g.gh * 4)
                    .map(|k| ((k / 4 % g.gw) * 3 + (k / 4 / g.gw) * 2 + k % 4 * 40) as u8)
                    .collect(),
            ] {
                let want = reference(&cells, &g, w, h, false);
                let fc = float(&cells);
                let mut up = Upsampler::with(&fc, &g, w, false);
                let mut got = vec![0u8; w * h * 4];
                for (y, row) in got.chunks_exact_mut(w * 4).enumerate() {
                    up.row(y, row);
                }
                let off = got.iter().zip(&want).filter(|(a, b)| a != b).count();
                let max = got
                    .iter()
                    .zip(&want)
                    .map(|(a, b)| a.abs_diff(*b))
                    .max()
                    .unwrap();
                assert!(
                    max <= 1 && off * 1000 <= got.len(),
                    "{w}x{h}: {off} off, max {max}"
                );
            }
        }
    }

    /// Turbo's fixed-point final pass against the by-the-book reference (with its five-point
    /// sharpen): random cells (the sharpen's overshoot at its largest, colour over alpha) and a
    /// smooth field, both grid phases on each axis, widths with and without a tail of fewer than
    /// four pixels. Every byte within a level, and few off at all: the cells are rounded to a
    /// sixteenth of a level and mixed along y to the same, so only values within about that of a
    /// half level round the other way, and exact halves (the smooth field has some) round up
    /// where the reference rounds them to even.
    #[test]
    fn turbo_final_pass_is_within_a_level_of_the_reference() {
        for (w, h, anchor) in [
            (37usize, 23usize, (0.0, 0.0)),
            (64, 41, (-7.0, 3.0)),
            (5, 3, (1.0, 1.0)),
            (1, 2, (0.0, 1.0)),
            (130, 9, (1.0, 0.0)),
        ] {
            let ctx = Ctx::new(Quality::Turbo, &[], w as u32, h as u32, anchor);
            let g = Cells::new(&ctx);
            for (smooth, cells) in [
                (false, noise(g.gw * g.gh * 4, 5 + w as u32)),
                (
                    true,
                    (0..g.gw * g.gh * 4)
                        .map(|k| ((k / 4 % g.gw) * 3 + (k / 4 / g.gw) * 2 + k % 4 * 40) as u8)
                        .collect(),
                ),
            ] {
                let want = reference(&cells, &g, w, h, true);
                let fc = float(&cells);
                let mut up = Upsampler::new(&fc, &g, &ctx);
                assert!(up.turbo);
                let mut got = vec![0u8; w * h * 4];
                for (y, row) in got.chunks_exact_mut(w * 4).enumerate() {
                    up.row(y, row);
                }
                let off = got.iter().zip(&want).filter(|(a, b)| a != b).count();
                let max = got
                    .iter()
                    .zip(&want)
                    .map(|(a, b)| a.abs_diff(*b))
                    .max()
                    .unwrap();
                let limit = if smooth {
                    got.len() / 500
                } else {
                    got.len() / 20
                };
                assert!(
                    max <= 1 && off <= limit,
                    "{w}x{h} smooth {smooth}: {off} off, max {max}"
                );
            }
        }
    }

    /// Round 7's output row, kept as the reference the final pass must match bit for bit.
    fn row_round7(cells: &[[f32; 4]], g: &Cells, width: usize, y: usize, out: &mut [u8]) {
        let (c0, sa) = (F4::splat(1.0 + 2.0 * SHARPEN), F4::splat(SHARPEN));
        let k255 = F4::splat(255.0);
        let hx = |j: usize, i: usize| {
            let at = |k: usize| F4::load(&cells[j * g.gw + k]).mul(k255);
            let (c, l, r) = (at(i), at(i.saturating_sub(1)), at((i + 1).min(g.gw - 1)));
            c.mul(c0).sub(l.add(r).mul(sa))
        };
        let hs = |j: usize, i: usize| {
            let (u, d) = (j.saturating_sub(1), (j + 1).min(g.gh - 1));
            hx(j, i).mul(c0).sub(hx(u, i).add(hx(d, i)).mul(sa))
        };
        let (ka, kb, wa, wb) = pair(y as i64 - i64::from(g.oy));
        let (wa, wb) = (F4::splat(wa), F4::splat(wb));
        let v: Vec<F4> = (0..g.gw)
            .map(|i| hs(ka, i).mul(wa).add(hs(kb, i).mul(wb)))
            .collect();
        let (q1, q3) = (F4::splat(0.25), F4::splat(0.75));
        let d0 = -i64::from(g.ox);
        let px = |x: usize| -> F4 {
            let d = d0 + x as i64;
            let k = (d >> 1) as usize;
            if d & 1 == 0 {
                v[k - 1].mul(q1).add(v[k].mul(q3))
            } else {
                v[k].mul(q3).add(v[k + 1].mul(q1))
            }
        };
        let out = &mut out[..width * 4];
        for (x, o) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            o.copy_from_slice(&F4::pack4([px(x); 4])[..4]);
        }
        for p in out.as_chunks_mut::<4>().0 {
            let a = p[3];
            p[0] = p[0].min(a);
            p[1] = p[1].min(a);
            p[2] = p[2].min(a);
        }
    }

    /// The final pass gives round 7's bytes: random cells (sharpen overshoot, saturation,
    /// colour over alpha) and values out of range, both grid phases on each axis, widths that
    /// are and are not a multiple of four pixels.
    #[test]
    fn final_pass_matches_round_7() {
        for (w, h, anchor) in [
            (37usize, 23usize, (0.0, 0.0)),
            (64, 41, (-7.0, 3.0)),
            (5, 3, (1.0, 1.0)),
            (1, 2, (0.0, 1.0)),
            (130, 9, (1.0, 0.0)),
        ] {
            let ctx = Ctx::new(Quality::Fast, &[], w as u32, h as u32, anchor);
            let g = Cells::new(&ctx);
            let fc: Vec<[f32; 4]> = noise(g.gw * g.gh * 4, 3 + w as u32)
                .as_chunks::<4>()
                .0
                .iter()
                .map(|p| p.map(|v| f32::from(v) / 200.0 - 0.1))
                .collect();
            let mut up = Upsampler::with(&fc, &g, w, false);
            let (mut got, mut want) = (vec![0u8; w * 4], vec![0u8; w * 4]);
            for y in 0..h {
                up.row(y, &mut got);
                row_round7(&fc, &g, w, y, &mut want);
                assert_eq!(got, want, "{w}x{h} anchor {anchor:?} row {y}");
            }
        }
    }

    /// Round 7's bytes at the edges of f32: subnormal, negative zero and NaN cells, cells far
    /// out of range either way, and steps between them, at both grid phases on each axis and
    /// widths with and without a tail of fewer than four pixels.
    #[test]
    fn final_pass_matches_round_7_at_extremes() {
        let vals = [
            0.0f32,
            -0.0,
            1e-40,
            -1e-40,
            1e-38,
            f32::MIN_POSITIVE,
            0.5 / 255.0,
            1.5 / 255.0,
            0.25,
            1.0,
            -1.0,
            3.0,
            1e30,
            -1e30,
            f32::NAN,
        ];
        for (w, h, anchor) in [
            (37usize, 23usize, (0.0, 0.0)),
            (66, 19, (1.0, 1.0)),
            (64, 9, (0.0, 1.0)),
        ] {
            let ctx = Ctx::new(Quality::Fast, &[], w as u32, h as u32, anchor);
            let g = Cells::new(&ctx);
            for seed in 0..4 {
                let fc: Vec<[f32; 4]> = noise(g.gw * g.gh * 4, 11 + seed + w as u32)
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|p| p.map(|v| vals[usize::from(v) % vals.len()]))
                    .collect();
                let mut up = Upsampler::with(&fc, &g, w, false);
                let (mut got, mut want) = (vec![0u8; w * 4], vec![0u8; w * 4]);
                for y in 0..h {
                    up.row(y, &mut got);
                    row_round7(&fc, &g, w, y, &mut want);
                    assert_eq!(got, want, "{w}x{h} anchor {anchor:?} seed {seed} row {y}");
                }
            }
        }
    }

    /// A constant grid comes back as the same constant, and a ramp of whole cells comes back
    /// as the ramp at every pixel away from the margin.
    #[test]
    fn final_pass_keeps_constants_and_ramps() {
        let ctx = Ctx::new(Quality::Fast, &[], 40, 30, (0.0, 0.0));
        let g = Cells::new(&ctx);
        let flat: Vec<u8> = [10u8, 200, 77, 255].repeat(g.gw * g.gh);
        let fc = float(&flat);
        let mut up = Upsampler::with(&fc, &g, 40, false);
        let mut row = vec![0u8; 160];
        for y in 0..30 {
            up.row(y, &mut row);
            assert!(row.chunks(4).all(|p| p == [10, 200, 77, 255]), "row {y}");
        }
        // 8 levels per cell in x: 4 per pixel, with pixel centres at a quarter cell.
        let ramp: Vec<u8> = (0..g.gw * g.gh)
            .flat_map(|k| [(8 * (k % g.gw)) as u8, 0, 0, 255])
            .collect();
        let fc = float(&ramp);
        let mut up = Upsampler::with(&fc, &g, 40, false);
        up.row(10, &mut row);
        for x in 2..38 {
            // Pixel x's centre is at grid coordinate (x + 0.5 - ox) / 2 - 0.5 cells.
            let gx = (x as f64 + 0.5 - f64::from(g.ox)) / 2.0 - 0.5;
            assert_eq!(f64::from(row[x * 4]), (8.0 * gx).round_ties_even(), "x {x}");
        }
    }
}
