//! The public entry point: decode a command buffer and draw its scene.
//!
//! The canvas starts transparent; [`Image::rgba`] is premultiplied RGBA8. Device pixel (0, 0) is
//! scene point (`view_x`, `view_y`). It draws fills, strokes, groups (with masks, colour matrix
//! and blur), externals, noise layers and grain (`crate::effects`). In [`Quality::Fast`], blurred
//! content is computed on a coarse grid (`crate::fast`); [`Quality::Turbo`] draws as Fast, with
//! noise layers on the coarse frame's cells too (`crate::coarse`).
//!
//! # Groups
//!
//! A group with opacity 1, no mask, no region and no effect draws its children straight onto its
//! parent (resvg's non-isolated group). Any other group draws into a layer (`crate::layer`):
//! children, then colour matrix, then blur, then mask, then composite with opacity.
//!
//! - `transform` applies to the children only. The region and the mask are in the parent's user
//!   space (at the top level, the canvas's).
//! - With a `region`, the layer is the region's pixel box (`floor(x)`, `floor(y)`, `ceil(w)`,
//!   `ceil(h)`, resvg's rounding of a filter region) and clips the children; a region with no area
//!   draws nothing. With effects it is the filter region.
//! - Without a region, the layer is the device box of everything the children can touch, grown by
//!   2 pixels (resvg's rule) or by the blur's reach. resvg never clips a group's content where it
//!   crosses the canvas edge, and tiny-skia antialiases a path clipped at a pixmap edge
//!   differently from an unclipped one, so a layer the size of the canvas would not match resvg.
//!   Every layer (plain or with effects) is clipped to the canvas grown by 2 canvas sizes each
//!   side, resvg's limit. When that box would push live layer memory past the budget, the layer
//!   is cut to the canvas grown by 64 pixels plus the blur's reach instead (it can then differ
//!   from resvg on curves crossing the canvas edge).
//! - The mask is luminance x alpha (`crate::layer::mask`), drawn at full resolution into a layer
//!   of the same box. It is not clipped to the canvas.
//! - Layer buffers come from a pool and are reused; at most [`crate::layer::MAX_LIVE_BYTES`] are
//!   alive at once (blur scratch included); past it a layer falls back to the smaller box above,
//!   and only if that does not fit either does the render fail with [`Error::Size`].
//!
//! # Externals
//!
//! Every external slot is checked before anything is drawn, including those in invisible groups
//! (as is the rule that a group's transform cannot go with blur or a colour matrix:
//! [`Error::Invalid`]).
//! The image is composited source-over at its bounds, which are output pixels: an enclosing
//! group's opacity, mask and effects apply to it, its transform does not. Colour channels above
//! alpha (not premultiplied) are clamped to alpha.

use std::fmt;

use crate::geom;

use crate::cmd::{
    DecodeError, DrawOpts, GroupOpts, MAX_NOISE_DEPTH, MAX_OCTAVES, MAX_TILE_PIXELS, Op, Paint,
    Region, Shape, TileOpts,
};
use crate::encode::{
    EncodeError, EncodeMode, SpeedPng, SpeedStrip, StripError, encode_png, encode_strip,
};
use crate::layer::{self, Pool};
use crate::profile::{self, Stage};
use crate::simd::F4;
use crate::{coarse, draw, effects, fast, turbo_raster};

/// How hard to work. `Exact` is the reference; `Fast` may compute blurred content on a coarser
/// grid but must still meet the fidelity bar. Geometry is drawn the same in Fast and Exact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quality {
    Fast,
    Exact,
    /// Opt in (Task 11 round 4): `Fast`, plus noise layers (the nebula's gas) on the coarse
    /// frame's cells (`crate::coarse`), and since round 19 its own fills for simple radial
    /// gradients (a covering rect, an ellipse fading at its rim) and small solid ellipses
    /// (`crate::turbo_raster`). Not held to "wherever Fast meets the bar, Turbo does too": the
    /// caller's own parity checks against resvg guard it. Draws Fast's bytes for a scene with
    /// nothing more to put on the cells and none of those fills.
    Turbo,
}

/// How a frame is drawn inside the engine: Turbo draws as `Fast` (with `Ctx::turbo` set), so
/// Turbo cannot reach a per-op quality branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Draw {
    Fast,
    Exact,
}

/// Host drawn pixels for one External slot: premultiplied RGBA8, exactly bounds sized.
/// `bounds` is `(x, y, w, h)` in device pixels and must equal the op's bounds.
#[derive(Debug, Clone, Copy)]
pub struct External<'a> {
    pub rgba: &'a [u8],
    pub bounds: (u32, u32, u32, u32),
}

/// A rendered picture: `width * height` premultiplied RGBA8 pixels, row major.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The command buffer is malformed.
    Decode(DecodeError),
    /// The canvas, or a layer, could not be allocated.
    Size,
    /// External slot `n` has no image, or its image does not match the op's bounds.
    External(u32),
    /// The scene uses an op this renderer does not draw yet.
    Unsupported(&'static str),
    /// The scene is well formed but breaks a drawing rule: a group with a transform and an
    /// effect (blur or colour matrix), a noise source with more than [`crate::cmd::MAX_OCTAVES`]
    /// octaves, or noise layers nested more than [`crate::cmd::MAX_NOISE_DEPTH`] deep.
    Invalid(&'static str),
    /// PNG encoding failed (`render_png`).
    Encode(EncodeError),
    /// A strip's rows are out of range (`render_rows`, `render_png_strip`).
    Strip(StripError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Decode(e) => e.fmt(f),
            Error::Size => f.write_str("canvas too large to allocate"),
            Error::External(slot) => write!(f, "external slot {slot}: missing or wrong size"),
            Error::Unsupported(what) => write!(f, "unsupported: {what}"),
            Error::Invalid(what) => write!(f, "invalid scene: {what}"),
            Error::Encode(e) => e.fmt(f),
            Error::Strip(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Decode(e) => Some(e),
            Error::Encode(e) => Some(e),
            Error::Strip(e) => Some(e),
            _ => None,
        }
    }
}

impl From<DecodeError> for Error {
    fn from(e: DecodeError) -> Self {
        Error::Decode(e)
    }
}

/// Decode `cmds` and draw it. `externals[n]` supplies slot `n`.
pub fn render(cmds: &[u8], quality: Quality, externals: &[External]) -> Result<Image, Error> {
    let _turbo = turbo_raster::Scope::new(quality == Quality::Turbo);
    let mut sink = ImageSink::default();
    let (width, height) = coarse::frame(cmds, quality, externals, &mut sink, None)?;
    Ok(Image {
        width,
        height,
        rgba: sink.rgba,
    })
}

thread_local! {
    /// The window's rows of the canvas a fill is drawing onto right now (`Target::rows`), set by
    /// [`CoverRows`] around a fill onto a strip's canvas. The covering fills
    /// (`crate::raster::fill_cover`, its Turbo copy, `fill_cover_solid`) draw only these rows:
    /// each of their pixels is a function of its own position, so the rows drawn are the whole
    /// frame's.
    static COVER_ROWS: std::cell::Cell<Option<(u32, u32)>> = const { std::cell::Cell::new(None) };
}

/// The rows of `h` a covering fill draws now (see [`COVER_ROWS`]): all of them outside a strip.
pub(crate) fn cover_rows(h: usize) -> std::ops::Range<usize> {
    match COVER_ROWS.get() {
        Some((r0, r1)) => (r0 as usize).min(h)..(r1 as usize).min(h),
        None => 0..h,
    }
}

/// Sets [`COVER_ROWS`] for its lifetime.
struct CoverRows(Option<(u32, u32)>);

impl CoverRows {
    fn set(rows: Option<(u32, u32)>) -> CoverRows {
        CoverRows(COVER_ROWS.replace(rows))
    }
}

impl Drop for CoverRows {
    fn drop(&mut self) {
        COVER_ROWS.set(self.0);
    }
}

/// Rows `y0..y1` of [`render`]'s picture (a `width` x `y1 - y0` image), drawing only what those
/// rows need: in Fast's and Turbo's coarse frame the final pass and the canvas composites
/// (`crate::coarse::frame`), in every other frame the canvas's rows and each layer's rows the
/// strip needs, with an effect's reach around them (`draw_full`). The rows match the whole
/// render's within a few levels on a few pixels: geometry is clipped and walked as in the whole
/// frame, but moved to the strip's rows it rounds differently in `f32` (docs/svg/README.md,
/// "Strips"; crates/pigment-render/tests/strips.rs bounds it).
///
/// # Errors
/// As [`render`], and [`Error::Strip`] unless `y0 < y1 <= height`.
pub fn render_rows(
    cmds: &[u8],
    quality: Quality,
    externals: &[External],
    (y0, y1): (u32, u32),
) -> Result<Image, Error> {
    let height = strip_height(cmds, (y0, y1))?;
    let _turbo = turbo_raster::Scope::new(quality == Quality::Turbo);
    let mut sink = ImageSink::default();
    let (width, _) = coarse::frame(cmds, quality, externals, &mut sink, Some((y0, y1)))?;
    debug_assert!(y1 <= height);
    Ok(Image {
        width,
        height: y1 - y0,
        rgba: sink.rgba,
    })
}

/// The canvas height in `cmds`' header, once `rows` are checked against it (`y0 < y1 <=
/// height`).
fn strip_height(cmds: &[u8], (y0, y1): (u32, u32)) -> Result<u32, Error> {
    // A buffer too short for its header: the decoder's own error.
    let Some(&[a, b, c, d]) = cmds.get(8..12) else {
        return Err(crate::cmd::decode(cmds)
            .err()
            .map_or(Error::Size, Error::Decode));
    };
    let height = u32::from_le_bytes([a, b, c, d]);
    if y0 < y1 && y1 <= height {
        Ok(height)
    } else {
        Err(Error::Strip(StripError::Rows))
    }
}

/// Rows `y0..y1` of the picture as a strip of its PNG (`crate::encode::encode_strip`; RGBA when
/// `alpha`, else RGB): [`crate::encode::stitch_png`] of every strip, in order, is a PNG of
/// [`render`]'s whole picture. In "speed" mode the strip's rows go straight into it as they are
/// made; a "small" strip also draws row `y0 - 1`, which it filters its first row against.
///
/// # Errors
/// As [`render_rows`].
pub fn render_png_strip(
    cmds: &[u8],
    quality: Quality,
    externals: &[External],
    alpha: bool,
    mode: EncodeMode,
    (y0, y1): (u32, u32),
) -> Result<Vec<u8>, Error> {
    let height = strip_height(cmds, (y0, y1))?;
    if mode == EncodeMode::Speed {
        let _turbo = turbo_raster::Scope::new(quality == Quality::Turbo);
        let mut sink = StripSink {
            alpha,
            height,
            rows: (y0, y1),
            strip: None,
        };
        coarse::frame(cmds, quality, externals, &mut sink, Some((y0, y1)))?;
        let strip = sink.strip.ok_or(Error::Size)?;
        return strip.finish().map_err(Error::Strip);
    }
    // "small": the row above too, for the first row's filter.
    let from = y0.saturating_sub(1);
    let img = render_rows(cmds, quality, externals, (from, y1))?;
    let stride = img.width as usize * 4;
    let (above, rows) = if from < y0 {
        let (a, r) = img.rgba.split_at(stride);
        (Some(a), r)
    } else {
        (None, &img.rgba[..])
    };
    encode_strip(rows, above, img.width, height, (y0, y1), alpha, mode).map_err(Error::Strip)
}

/// Decode `cmds`, draw it and encode it as PNG: RGBA when `alpha`, else RGB (see
/// [`crate::encode::encode_png`]). The same bytes as `encode_png` of [`render`]'s pixels; in
/// "speed" mode, Fast writes the final rows straight into the PNG (`crate::coarse`).
pub fn render_png(
    cmds: &[u8],
    quality: Quality,
    externals: &[External],
    alpha: bool,
    mode: EncodeMode,
) -> Result<Vec<u8>, Error> {
    let _turbo = turbo_raster::Scope::new(quality == Quality::Turbo);
    if mode == EncodeMode::Speed {
        let mut sink = PngSink { alpha, png: None };
        coarse::frame(cmds, quality, externals, &mut sink, None)?;
        return sink.png.map(SpeedPng::finish).ok_or(Error::Size);
    }
    let img = render(cmds, quality, externals)?;
    encode_png(&img.rgba, img.width, img.height, alpha, mode).map_err(Error::Encode)
}

/// Where a frame's pixels go: the whole premultiplied RGBA image at once, or row by row in
/// order (`crate::coarse`'s bands).
pub(crate) trait Sink {
    /// Called once, before any row.
    fn begin(&mut self, width: u32, height: u32) -> Result<(), Error>;
    /// Row `y` (premultiplied RGBA).
    fn row(&mut self, y: usize, rgba: &[u8]);
    /// Every row at once (instead of `row`).
    fn image(&mut self, rgba: Vec<u8>);
}

#[derive(Default)]
struct ImageSink {
    rgba: Vec<u8>,
    stride: usize,
    height: usize,
}

impl Sink for ImageSink {
    fn begin(&mut self, width: u32, height: u32) -> Result<(), Error> {
        self.stride = width as usize * 4;
        self.height = height as usize;
        Ok(())
    }

    fn row(&mut self, y: usize, rgba: &[u8]) {
        if self.rgba.capacity() == 0 {
            // Rows come only when the frame makes them (bands); reserved on the first.
            self.rgba.reserve_exact(self.stride * self.height);
        }
        debug_assert_eq!(self.rgba.len(), y * self.stride);
        self.rgba.extend_from_slice(rgba);
    }

    fn image(&mut self, rgba: Vec<u8>) {
        self.rgba = rgba;
    }
}

struct PngSink {
    alpha: bool,
    png: Option<SpeedPng>,
}

impl Sink for PngSink {
    fn begin(&mut self, width: u32, height: u32) -> Result<(), Error> {
        self.png = Some(SpeedPng::new(width as usize, height as usize, self.alpha));
        Ok(())
    }

    fn row(&mut self, _y: usize, rgba: &[u8]) {
        if let Some(p) = self.png.as_mut() {
            p.row(rgba);
        }
    }

    fn image(&mut self, rgba: Vec<u8>) {
        if let Some(p) = self.png.as_mut() {
            let n = p.src_row();
            for r in rgba.chunks_exact(n) {
                p.row(r);
            }
        }
    }
}

/// A strip's rows into a "speed" strip (`render_png_strip`), row by row as the frame makes them.
struct StripSink {
    alpha: bool,
    height: u32,
    rows: (u32, u32),
    strip: Option<SpeedStrip>,
}

impl Sink for StripSink {
    fn begin(&mut self, width: u32, _rows: u32) -> Result<(), Error> {
        self.strip = Some(SpeedStrip::new(width, self.height, self.rows, self.alpha));
        Ok(())
    }

    fn row(&mut self, _y: usize, rgba: &[u8]) {
        if let Some(s) = self.strip.as_mut() {
            s.row(rgba);
        }
    }

    fn image(&mut self, rgba: Vec<u8>) {
        if let Some(s) = self.strip.as_mut() {
            let n = s.src_row();
            for r in rgba.chunks_exact(n) {
                s.row(r);
            }
        }
    }
}

/// Today's frame: every op drawn onto a full-resolution canvas (Exact, and Fast where the coarse
/// frame does not apply). Returns the canvas's pixels.
///
/// In a strip render (`ctx.window`), the canvas is the window's rows only (a target at
/// `oy = y0`), and each layer is cut to the rows its parent needs ([`window_cut`]), so a strip
/// costs about its share of the frame. The returned pixels are then the window's rows.
pub(crate) fn draw_full(
    ops: &[Op],
    user: geom::Transform,
    ctx: &Ctx,
    pool: &mut Pool,
) -> Result<Vec<u8>, Error> {
    let setup_span = profile::span(Stage::Setup);
    let (w0, w1) = ctx.window.unwrap_or((0, ctx.height));
    ctx.cut.set(ctx.window.is_some());
    // A strip's canvas reaches `STRIP_GUARD` rows past the window each way: geometry crossing
    // the canvas edge is clipped there, outside the rows kept (clipping moves a clipped line's
    // start, which antialiased hairlines and thin strokes show near the cut).
    let guard = STRIP_GUARD;
    let (y0, y1) = if ctx.window.is_some() {
        (w0.saturating_sub(guard), (w1 + guard).min(ctx.height))
    } else {
        (w0, w1)
    };
    let mut pixmap = geom::Pixmap::new(ctx.width, y1 - y0).ok_or(Error::Size)?;
    drop(setup_span);
    let mut target = Target {
        pm: pixmap.as_mut(),
        ox: 0,
        oy: y0 as i32,
        scale: 1,
        float: None,
        // The rows kept: the windowed writers (composites, noise grids, grain) skip the rest.
        rows: ctx.window.map(|_| (w0 - y0, w1 - y0)),
        uncut: ctx.window.map(|_| (0, i64::from(ctx.height))),
    };
    draw_ops(ops, &mut target, user, ctx, pool)?;
    let rgba = pixmap.take();
    if (y0, y1) == (w0, w1) {
        return Ok(rgba);
    }
    let stride = ctx.width as usize * 4;
    Ok(rgba[(w0 - y0) as usize * stride..(w1 - y0) as usize * stride].to_vec())
}

/// What every op needs besides its target.
pub(crate) struct Ctx<'a, 'e> {
    /// Turbo draws as `Draw::Fast`, with `turbo` set.
    pub(crate) quality: Draw,
    /// Turbo: noise layers may go to the coarse frame's cells (`crate::coarse`).
    pub(crate) turbo: bool,
    externals: &'a [External<'e>],
    /// The output canvas size.
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// Where scene point (0, 0) lands in device pixels: Fast's coarse grids are anchored here,
    /// so a crop computes the same cells as the full scene.
    pub(crate) anchor: (f32, f32),
    /// Set when drawing on a cell grid (`crate::coarse`) meets content the grid cannot hold
    /// (a cut strip, a layer cut to the memory budget): the frame is then drawn again as today.
    pub(crate) bail: std::cell::Cell<bool>,
    /// A strip render (`render_rows`): the device rows `y0..y1` the caller keeps. Every decision
    /// (the plan, layer boxes, grids) is still the whole frame's, so those rows come out as the
    /// whole frame's; only work that cannot reach them is skipped. `None`: every row.
    pub(crate) window: Option<(u32, u32)>,
    /// Set by [`draw_full`] in a strip render: its canvas is the window's rows only, and layers
    /// are cut to the rows they feed ([`window_cut`]). The coarse frame keeps the whole frame's
    /// layer boxes (its strips are exact already).
    pub(crate) cut: std::cell::Cell<bool>,
}

impl<'a, 'e> Ctx<'a, 'e> {
    pub(crate) fn new(
        quality: Quality,
        externals: &'a [External<'e>],
        width: u32,
        height: u32,
        anchor: (f32, f32),
    ) -> Self {
        let (quality, turbo) = match quality {
            Quality::Fast => (Draw::Fast, false),
            Quality::Turbo => (Draw::Fast, true),
            Quality::Exact => (Draw::Exact, false),
        };
        Ctx {
            quality,
            turbo,
            externals,
            width,
            height,
            anchor,
            bail: std::cell::Cell::new(false),
            window: None,
            cut: std::cell::Cell::new(false),
        }
    }
}

/// The context a tile's body is drawn in: a canvas of the tile's size, whole in a strip render.
pub(crate) fn tile_ctx<'a>(opts: &TileOpts, ctx: &Ctx) -> Ctx<'a, 'a> {
    Ctx {
        quality: ctx.quality,
        turbo: ctx.turbo,
        externals: &[],
        width: opts.width,
        height: opts.height,
        anchor: (0.0, 0.0),
        bail: std::cell::Cell::new(false),
        window: None,
        cut: std::cell::Cell::new(false),
    }
}

/// A pixmap and where it sits: its pixel (0, 0) is device pixel (`ox`, `oy`). With `scale` above
/// 1 it is a cell grid (Fast's coarse frame, `crate::coarse`): pixel (i, j) is the cell of
/// `scale` x `scale` device pixels from device (`ox + i scale`, `oy + j scale`), and holds the
/// value at the cell's centre.
pub(crate) struct Target<'p> {
    pub(crate) pm: geom::PixmapMut<'p>,
    pub(crate) ox: i32,
    pub(crate) oy: i32,
    pub(crate) scale: u32,
    /// The coarse frame's float cells (premultiplied RGBA, 0..1, one per pixel of `pm`): the
    /// canvas proper. `pm` is then scratch for the 8-bit writers (tiny-skia fills, layer
    /// composites), flushed onto the cells before any float write and at the end (see `flush`).
    /// Only layers merged straight onto the cells stay unrounded; what goes through the scratch
    /// is 8-bit, as on today's canvas. Empty until the first flush: cells nothing has written
    /// are transparent, and the first flush makes them from `pm` without zeroing them first.
    pub(crate) float: Option<&'p mut Vec<[f32; 4]>>,
    /// A strip render's window (`render_rows`): only `pm` rows in this range need to be right,
    /// and the writers onto the canvas (flush, layer composites, merges) may skip the others.
    /// Every value they write inside it is the one the whole frame writes there: each is a
    /// per-pixel blend. `float` then holds these rows only (its index 0 is row `rows.0`).
    /// `None`: every row.
    pub(crate) rows: Option<(u32, u32)>,
    /// In a strip render (`Ctx::cut`): the device rows of the box this target stands for in the
    /// whole frame (the canvas, or the layer's uncut box), of which `pm` holds some. Geometry is
    /// clipped against this box, as in the whole frame (`crate::raster::Uncut`), so a curve
    /// crossing `pm`'s edge is cut where the whole frame cuts it. `None`: `pm`'s own rows.
    pub(crate) uncut: Option<(i64, i64)>,
}

impl Target<'_> {
    /// Composite what the 8-bit writers left in `pm` source-over onto the float cells, and clear
    /// `pm`. The cells under such a pixel are taken to 8 bits and composited with tiny-skia's
    /// lowp (8-bit) source-over, the arithmetic resvg's canvas uses, since resvg draws through
    /// tiny-skia (exact float blending read up to 3.8 dB below today's where a translucent cover
    /// sits between blurred groups). Nothing to do without float cells.
    ///
    /// Rounding: this rounds what is already on the cells wherever a later 8-bit op lands. A
    /// layer merged unrounded onto the cells (`fast::merge_onto`) keeps its float value only
    /// where nothing 8-bit is composited over it afterwards; under a later fill or layer
    /// composite its cells are taken to 8 bits here, as on today's 8-bit canvas.
    pub(crate) fn flush(&mut self) {
        let Some(f) = self.float.as_deref_mut() else {
            return;
        };
        let w = self.pm.width() as usize;
        let data = self.pm.data_mut();
        let k255 = F4::splat(255.0);
        // A pixel's levels over 255, as `v as f32 / 255.0` gives them (the same division).
        let levels = |p: &[u8; 4]| F4::from_u8(p).div(k255).to_array();
        // A strip's window: only its rows are flushed (each cell is its own pixel's blend).
        let (a, b) = match self.rows {
            Some((r0, r1)) => (r0 as usize * w, r1 as usize * w),
            None => (0, data.len() / 4),
        };
        if f.is_empty() {
            // Onto transparent cells: `d` is 0, so each cell is its pixel's levels over 255
            // (`p + div255(0)`), and 0 where the pixel has no alpha.
            let px = data.as_chunks::<4>().0;
            f.extend(px[a..b].iter().map(|p| match p[3] {
                0 => [0.0; 4],
                _ => levels(p),
            }));
            data[a * 4..b * 4].fill(0);
            return;
        }
        let data = &mut data[a * 4..b * 4];
        // tiny-skia's lowp source-over, which resvg's canvas uses: `s + div255(d * (255 - sa))`,
        // `div255(v) = (v + 255) >> 8`. `d` is the cell rounded to 8 bits (merged layers under
        // this op lose their extra precision here). Four channels at once in f32, where every
        // step is exact: `d (255 - sa) + 255` is a whole number under 2^16, and times 1/256
        // then floored it is the shift. A NaN cell counts as 0 (`max_num`), as the scalar
        // clamp and cast did, on every target. An opaque pixel replaces the cell (`d (255 - 255) +
        // 255` shifts to 0): its levels over 255. Sixty-four pixels, then four, with no alpha are
        // skipped at once.
        // The alpha bytes of four RGBA pixels read little-endian.
        const ALPHAS: u128 = 0xff00_0000_ff00_0000_ff00_0000_ff00_0000;
        let (inv256, zero) = (F4::splat(1.0 / 256.0), F4::splat(0.0));
        for (os, ps) in f.chunks_mut(64).zip(data.chunks_mut(256)) {
            // Sixty-four pixels at once first (a scratch with nothing on it is the common case).
            let (p16, tail) = ps.as_chunks::<16>();
            let alpha = p16.iter().fold(0, |a, c| a | u128::from_le_bytes(*c)) & ALPHAS;
            if alpha == 0 && tail.iter().all(|&b| b == 0) {
                continue;
            }
            for (os, ps) in os.chunks_mut(4).zip(ps.chunks_mut(16)) {
                if let Ok(four) = <[u8; 16]>::try_from(&*ps)
                    && u128::from_le_bytes(four) & ALPHAS == 0
                {
                    continue;
                }
                for (o, p) in os.iter_mut().zip(ps.as_chunks_mut::<4>().0) {
                    match p[3] {
                        0 => continue,
                        255 => *o = levels(p),
                        a => {
                            let ia = F4::splat(f32::from(255 - a));
                            let d = F4::load(o).mul(k255).nearest().max_num(zero).min(k255);
                            let shifted = d.mul(ia).add(k255).mul(inv256).floor();
                            *o = F4::from_u8(p).add(shifted).min(k255).div(k255).to_array();
                        }
                    }
                    *p = [0; 4];
                }
            }
        }
    }

    /// `user` (user space to device) followed by the move into this pixmap.
    pub(crate) fn local(&self, user: geom::Transform) -> geom::Transform {
        let t = user.post_translate(-self.ox as f32, -self.oy as f32);
        if self.scale == 1 {
            t
        } else {
            let k = 1.0 / self.scale as f32;
            t.post_scale(k, k)
        }
    }

    /// `b` grown to whole cells of this target's grid (`b` itself at scale 1).
    pub(crate) fn cells(&self, b: Bounds) -> Bounds {
        let s = i64::from(self.scale);
        if s == 1 {
            return b;
        }
        let (ox, oy) = (i64::from(self.ox), i64::from(self.oy));
        Bounds {
            x0: ox + (b.x0 - ox).div_euclid(s) * s,
            y0: oy + (b.y0 - oy).div_euclid(s) * s,
            x1: ox + (b.x1 - ox + s - 1).div_euclid(s) * s,
            y1: oy + (b.y1 - oy + s - 1).div_euclid(s) * s,
        }
    }

    /// A transparent layer over `b` (whole cells of this target's grid) on the same grid.
    pub(crate) fn layer(&self, b: Bounds, pool: &mut Pool) -> Result<geom::Pixmap, Error> {
        let s = self.scale;
        pool.pixmap(b.width() / s, b.height() / s)
    }
}

/// A box of device pixels, `x0..x1` by `y0..y1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Bounds {
    pub(crate) x0: i64,
    pub(crate) y0: i64,
    pub(crate) x1: i64,
    pub(crate) y1: i64,
}

impl Bounds {
    pub(crate) fn width(self) -> u32 {
        (self.x1 - self.x0) as u32
    }

    pub(crate) fn height(self) -> u32 {
        (self.y1 - self.y0) as u32
    }

    pub(crate) fn intersect(self, o: Bounds) -> Option<Bounds> {
        let b = Bounds {
            x0: self.x0.max(o.x0),
            y0: self.y0.max(o.y0),
            x1: self.x1.min(o.x1),
            y1: self.y1.min(o.y1),
        };
        (b.x0 < b.x1 && b.y0 < b.y1).then_some(b)
    }

    pub(crate) fn grow(self, d: i64) -> Bounds {
        Bounds {
            x0: self.x0 - d,
            y0: self.y0 - d,
            x1: self.x1 + d,
            y1: self.y1 + d,
        }
    }
}

/// A float clamped far outside any canvas, so it converts to `i64` safely.
fn px(v: f32) -> i64 {
    v.clamp(-1e9, 1e9) as i64
}

/// Draw `ops` in paint order onto `tgt`. `user` maps user space to device pixels.
pub(crate) fn draw_ops(
    ops: &[Op],
    tgt: &mut Target,
    user: geom::Transform,
    ctx: &Ctx,
    pool: &mut Pool,
) -> Result<(), Error> {
    let local = tgt.local(user);
    // A strip's target: its fills and strokes are clipped against the whole frame's box (see
    // `Target::uncut`); set around each, so nothing drawn into another pixmap sees it.
    let uncut = tgt.uncut.filter(|_| tgt.scale == 1).map(|(a, b)| {
        (
            (a - i64::from(tgt.oy)) as i32,
            (b - i64::from(tgt.oy)) as i32,
        )
    });
    let mut rest = ops;
    while let Some((op, tail)) = rest.split_first() {
        rest = tail;
        if ctx.bail.get() {
            // The cell grid met content it cannot hold: the frame is drawn again as today.
            return Ok(());
        }
        match op {
            Op::Fill { shape, paint, opts } => {
                // A strip's canvas: a covering fill draws the window's rows only.
                let _rows = CoverRows::set(tgt.rows);
                let _uncut = crate::raster::Uncut::set(uncut);
                let grow = |s: &Shape, o: &DrawOpts| {
                    coarse::grow_fill(s, o.transform.as_ref(), user, tgt, ctx)
                };
                let grown = grow(shape, opts);
                let shape = grown.as_ref().unwrap_or(shape);
                // A solid rect under a radial rect, the next op (a background and a sky):
                // one pass when both cover the canvas (`draw::fill_pair`).
                if let (
                    Shape::Rect { .. },
                    Paint::Solid(_),
                    Some((
                        Op::Fill {
                            shape: next @ Shape::Rect { .. },
                            paint: next_paint @ Paint::Radial { .. },
                            opts: next_opts,
                        },
                        after,
                    )),
                ) = (shape, paint, rest.split_first())
                {
                    let grown = grow(next, next_opts);
                    let next = grown.as_ref().unwrap_or(next);
                    let under = (shape, paint, opts);
                    if draw::fill_pair(&mut tgt.pm, under, (next, next_paint, next_opts), local) {
                        rest = after;
                        continue;
                    }
                }
                draw::fill(&mut tgt.pm, shape, paint, opts, local);
            }
            Op::Stroke {
                shape,
                paint,
                style,
                opts,
            } => {
                let _uncut = crate::raster::Uncut::set(uncut);
                draw::stroke(&mut tgt.pm, shape, paint, style, opts, local);
            }
            Op::External { slot, bounds } => {
                let rgba = external(ctx, *slot, bounds)?;
                composite_external(tgt, rgba, bounds, pool)?;
            }
            Op::Group {
                opts,
                mask,
                children,
            } => group(opts, mask.as_deref(), children, tgt, user, ctx, pool)?,
            Op::NoiseLayers { opts, shape } => {
                effects::noise_layers(opts, shape, tgt, user, ctx, pool)?
            }
            Op::Grain(opts) => effects::grain(opts, tgt, user, ctx, pool)?,
            Op::Tile { opts, children } => effects::tile(opts, children, tgt, user, ctx, pool)?,
        }
    }
    Ok(())
}

fn group(
    opts: &GroupOpts,
    mask: Option<&[Op]>,
    children: &[Op],
    tgt: &mut Target,
    user: geom::Transform,
    ctx: &Ctx,
    pool: &mut Pool,
) -> Result<(), Error> {
    let opacity = draw::unit(opts.opacity);
    // Fully transparent, or an empty mask (which hides everything): nothing shows.
    if opacity == 0.0 || mask.is_some_and(|m| m.is_empty()) {
        return Ok(());
    }
    let inner = child_transform(opts, user);
    let effects = layer::has_effects(opts);
    if opacity == 1.0 && mask.is_none() && opts.region.is_none() && !effects {
        return draw_ops(children, tgt, inner, ctx, pool);
    }
    let Some(b) = layer_bounds(opts, children, user, ctx) else {
        return Ok(());
    };
    let b = match fit_budget(b, opts, mask.is_some(), ctx, pool) {
        Some(c) if tgt.scale > 1 && c != b => {
            // A layer cut to the budget can differ from resvg at its cut: not for the grid.
            ctx.bail.set(true);
            return Ok(());
        }
        Some(b) => b,
        None => return Ok(()),
    };
    let fast_grid = ctx.quality == Draw::Fast && fast::coarse(opts, children, ctx.turbo);
    if tgt.scale > 1 && effects && !fast_grid {
        // Effects run on device pixels (`coarse::smooth` keeps these off the grid).
        ctx.bail.set(true);
        return Ok(());
    }
    // On a cell grid, a layer is whole cells; one that holds the canvas holds the grid's
    // margin too (see `coarse`).
    let lb = coarse::layer_box(tgt, b, ctx);
    let uncut = ctx.cut.get().then_some((lb.y0, lb.y1));
    // A strip: only the rows the target needs, and the blur's reach around them.
    // On Fast's grid the blur is made on cells over the whole layer, so the full-resolution layer
    // needs no reach: only the rows the target needs (and the guard).
    let reach = if fast_grid {
        0
    } else {
        i64::from(layer::effect_margin(opts))
    };
    let lb = match window_cut(lb, tgt, reach, 1, ctx) {
        Some(c) => c,
        None => return Ok(()),
    };
    let mut pm = if fast_grid {
        // Children and effects on the coarse grid; `None` when it already composited the layer.
        let direct = mask.is_none().then_some(opacity);
        match fast::group_layer(opts, children, b, lb, direct, tgt, inner, ctx, pool)? {
            Some(pm) => pm,
            None => return Ok(()),
        }
    } else {
        let mut pm = tgt.layer(lb, pool)?;
        let mut lt = Target {
            pm: pm.as_mut(),
            ox: lb.x0 as i32,
            oy: lb.y0 as i32,
            scale: tgt.scale,
            float: None,
            rows: cut_rows(ctx, lb),
            uncut,
        };
        draw_ops(children, &mut lt, inner, ctx, pool)?;
        layer::effects(&mut pm, opts, pool)?;
        pm
    };
    if let Some(mask_ops) = mask {
        let mut mpm = tgt.layer(lb, pool)?;
        let mut mt = Target {
            pm: mpm.as_mut(),
            ox: lb.x0 as i32,
            oy: lb.y0 as i32,
            scale: tgt.scale,
            float: None,
            rows: cut_rows(ctx, lb),
            uncut,
        };
        draw_ops(mask_ops, &mut mt, user, ctx, pool)?;
        layer::mask(&mut pm, &mpm, pool)?;
        pool.give(mpm.take());
    }
    let b = lb;
    composite(tgt, &pm, b, opacity);
    pool.give(pm.take());
    Ok(())
}

/// In a strip render (`ctx.window`, on device pixels): `b` cut to the rows of `tgt` that are
/// drawn, grown by `reach` (an effect's reach, so the rows kept are the whole layer's there),
/// with the cut's top kept on `b.y0`'s phase of `step` (a grid's cells stay where the whole
/// frame puts them). `b` itself outside a strip or on a cell grid; `None` when nothing of `b`
/// is needed.
pub(crate) fn window_cut(
    b: Bounds,
    tgt: &Target,
    reach: i64,
    step: i64,
    ctx: &Ctx,
) -> Option<Bounds> {
    if !ctx.cut.get() || tgt.scale != 1 {
        return Some(b);
    }
    let (mut n0, mut n1) = (
        i64::from(tgt.oy),
        i64::from(tgt.oy) + i64::from(tgt.pm.height()),
    );
    if let Some((r0, r1)) = tgt.rows {
        n0 = n0.max(i64::from(tgt.oy) + i64::from(r0));
        n1 = n1.min(i64::from(tgt.oy) + i64::from(r1));
    }
    let step = step.max(1);
    // The guard rows too: geometry is clipped at a layer's edge as at the canvas's.
    let reach = reach + i64::from(STRIP_GUARD);
    let (lo, hi) = (n0 - reach, n1 + reach);
    let y0 = if lo > b.y0 {
        b.y0 + (lo - b.y0).div_euclid(step) * step
    } else {
        b.y0
    };
    let y1 = if hi < b.y1 {
        (b.y0 + (hi - b.y0 + step - 1).div_euclid(step) * step).min(b.y1)
    } else {
        b.y1
    };
    (y0 < y1).then_some(Bounds { y0, y1, ..b })
}

/// See [`draw_full`].
pub(crate) const STRIP_GUARD: u32 = 16;

/// A layer's `Target::rows` in a strip render: all of its rows (it is cut to what it feeds,
/// [`window_cut`]), set so the windowed writers inside it work on its rows only. `None` outside
/// a strip render (and on a cell grid, whose layers are not cut).
pub(crate) fn cut_rows(ctx: &Ctx, b: Bounds) -> Option<(u32, u32)> {
    ctx.cut.get().then_some((0, b.height()))
}

/// The transform for a group's children.
pub(crate) fn child_transform(opts: &GroupOpts, user: geom::Transform) -> geom::Transform {
    match &opts.transform {
        Some(m) => user.pre_concat(draw::transform(m)),
        None => user,
    }
}

/// The device box of a group's layer (see the module docs), or `None` when it draws nothing.
pub(crate) fn layer_bounds(
    opts: &GroupOpts,
    children: &[Op],
    user: geom::Transform,
    ctx: &Ctx,
) -> Option<Bounds> {
    let effects = layer::has_effects(opts);
    let margin = i64::from(layer::effect_margin(opts));
    let b = match opts.region {
        Some(r) => region_bounds(r, user)?,
        None => {
            let r = content_bounds(children, child_transform(opts, user), ctx)?;
            let pad = if effects { margin.max(2) } else { 2 };
            // resvg: floor the origin, ceil the size, then pad.
            let (x0, y0) = (px(r.x().floor()), px(r.y().floor()));
            Bounds {
                x0: x0 - pad,
                y0: y0 - pad,
                x1: x0 + px(r.width().ceil()) + pad,
                y1: y0 + px(r.height().ceil()) + pad,
            }
        }
    };
    b.intersect(layer_limit(ctx))
}

/// resvg's limit for any layer, plain or filtered: the canvas grown by twice its size each side.
/// A smaller limit would cut content crossing the canvas edge, and tiny-skia's edge clipper
/// changes cut curves even inside the canvas.
pub(crate) fn layer_limit(ctx: &Ctx) -> Bounds {
    let (w, h) = (i64::from(ctx.width), i64::from(ctx.height));
    Bounds {
        x0: -2 * w,
        y0: -2 * h,
        x1: 3 * w,
        y1: 3 * h,
    }
}

/// The canvas grown by [`FALLBACK_MARGIN`] plus `reach`: where a layer that does not fit the
/// memory budget is cut to.
pub(crate) fn fallback_box(ctx: &Ctx, reach: i64) -> Bounds {
    Bounds {
        x0: 0,
        y0: 0,
        x1: i64::from(ctx.width),
        y1: i64::from(ctx.height),
    }
    .grow(FALLBACK_MARGIN + reach)
}

/// How far past the canvas a layer reaches when its resvg-sized box does not fit the budget.
const FALLBACK_MARGIN: i64 = 64;

/// `b`, or, when the layer (with its mask layer and blur scratch) would push live layer bytes past
/// [`layer::MAX_LIVE_BYTES`], `b` cut to the canvas grown by [`FALLBACK_MARGIN`] plus the blur's
/// reach. The cut layer can differ from resvg on curves crossing the canvas edge (tiny-skia
/// clips them), which is better than failing. `None` when the cut box is empty.
fn fit_budget(b: Bounds, opts: &GroupOpts, masked: bool, ctx: &Ctx, pool: &Pool) -> Option<Bounds> {
    let need = |b: Bounds| {
        let (w, h) = ((b.x1 - b.x0) as usize, (b.y1 - b.y0) as usize);
        let px = w.saturating_mul(h);
        let layers = px
            .saturating_mul(4)
            .saturating_mul(if masked { 2 } else { 1 });
        // The mask's luminance plane.
        let lum = if masked { px } else { 0 };
        let blur = if opts.blur > 0.0 {
            layer::blur_scratch_bytes(w, h, opts.blur)
        } else {
            0
        };
        layers.saturating_add(lum).saturating_add(blur)
    };
    if pool.fits(need(b)) {
        return Some(b);
    }
    b.intersect(fallback_box(ctx, i64::from(layer::effect_margin(opts))))
}

/// The pixel box of a region under `user`: resvg's rounding of a filter region (floor the
/// origin, ceil the size). `None` when the region has no area.
pub(crate) fn region_bounds(r: Region, user: geom::Transform) -> Option<Bounds> {
    if r.w <= 0.0 || r.h <= 0.0 {
        return None;
    }
    let d = geom::Rect::from_xywh(r.x, r.y, r.w, r.h)?.transform(user)?;
    let (x0, y0) = (px(d.x().floor()), px(d.y().floor()));
    Some(Bounds {
        x0,
        y0,
        x1: x0 + px(d.width().ceil()).max(1),
        y1: y0 + px(d.height().ceil()).max(1),
    })
}

/// A device box holding everything `ops` can draw (conservative), or `None` when they draw
/// nothing.
pub(crate) fn content_bounds(ops: &[Op], user: geom::Transform, ctx: &Ctx) -> Option<geom::Rect> {
    let mut acc: Option<geom::Rect> = None;
    for op in ops {
        let r = match op {
            Op::Fill { shape, opts, .. } => draw::bounds(shape, None, opts, user),
            Op::Stroke {
                shape, style, opts, ..
            } => draw::bounds(shape, Some(style), opts, user),
            Op::Group { opts, children, .. } => {
                if draw::unit(opts.opacity) == 0.0 {
                    None
                } else {
                    layer_bounds(opts, children, user, ctx).and_then(|b| {
                        geom::Rect::from_ltrb(b.x0 as f32, b.y0 as f32, b.x1 as f32, b.y1 as f32)
                    })
                }
            }
            Op::External { bounds, .. } => {
                geom::Rect::from_xywh(bounds.x, bounds.y, bounds.w, bounds.h)
            }
            Op::NoiseLayers { opts, .. } => {
                let r = opts.region;
                geom::Rect::from_xywh(r.x, r.y, r.w, r.h).and_then(|r| r.transform(user))
            }
            Op::Grain(_) | Op::Tile { .. } => {
                geom::Rect::from_xywh(0.0, 0.0, ctx.width as f32, ctx.height as f32)
            }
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

/// Draw `layer` (placed at `b`) onto `tgt` with `opacity`, the way resvg composites a group layer:
/// a pattern of the layer filling its box. On a cell grid, `b` is whole cells of it. Pigment's
/// own blend with tiny-skia's bytes ([`layer::composite`]).
pub(crate) fn composite(tgt: &mut Target, layer: &geom::Pixmap, b: Bounds, opacity: f32) {
    let _p = profile::span(Stage::Composite);
    let s = i64::from(tgt.scale);
    let (dx, dy) = (
        (b.x0 - i64::from(tgt.ox)) / s,
        (b.y0 - i64::from(tgt.oy)) / s,
    );
    let near = dx.abs() <= layer::OVER_LIMIT && dy.abs() <= layer::OVER_LIMIT;
    let Some((r0, r1)) = tgt.rows.filter(|_| near) else {
        layer::composite(&mut tgt.pm, layer.as_ref(), dx, dy, opacity);
        return;
    };
    // A strip's window: the layer's rows over the target's rows `r0..r1` only (`draw_over`'s
    // blend is per pixel, so they are the whole composite's rows).
    let (lh, lw) = (i64::from(layer.height()), layer.width());
    let (t0, t1) = (
        (i64::from(r0) - dy).clamp(0, lh),
        (i64::from(r1) - dy).clamp(0, lh),
    );
    if t0 >= t1 {
        return;
    }
    let stride = lw as usize * 4;
    let part = &layer.data()[t0 as usize * stride..t1 as usize * stride];
    if let Some(src) = geom::PixmapRef::from_bytes(part, lw, (t1 - t0) as u32) {
        // `dy + t0` is `dy` or a target row: as near as `dy`, so `draw_over` draws it.
        let drawn = layer::draw_over(&mut tgt.pm, src, dx, dy + t0, opacity);
        debug_assert!(drawn);
    }
}

/// Composite a checked external image source-over at its bounds.
fn composite_external(
    tgt: &mut Target,
    rgba: &[u8],
    bounds: &Region,
    pool: &mut Pool,
) -> Result<(), Error> {
    let (w, h) = (bounds.w as u32, bounds.h as u32);
    if w == 0 || h == 0 {
        return Ok(());
    }
    let premultiplied = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]);
    let mut fixed = None;
    if !premultiplied {
        let mut v = pool.bytes(rgba.len())?;
        for (d, s) in v
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(rgba.as_chunks::<4>().0.iter())
        {
            let a = s[3];
            d.copy_from_slice(&[s[0].min(a), s[1].min(a), s[2].min(a), a]);
        }
        fixed = Some(v);
    }
    let src = fixed.as_deref().unwrap_or(rgba);
    if let Some(img) = geom::PixmapRef::from_bytes(src, w, h) {
        // tiny-skia's `draw_pixmap` bytes.
        let (x, y) = (bounds.x as i32 - tgt.ox, bounds.y as i32 - tgt.oy);
        layer::draw_pixmap(&mut tgt.pm, img, x, y);
    }
    if let Some(v) = fixed {
        pool.give(v);
    }
    Ok(())
}

/// A noise source with more than [`MAX_OCTAVES`] octaves, or noise layers nested more than
/// [`MAX_NOISE_DEPTH`] deep. Each octave is a pass over every pixel (and Fast builds a table per
/// octave first), so a huge count would loop for hours (as resvg does) or exhaust memory; each
/// nested level takes about 20 KB of stack in Fast, and WASM has 1 MiB. Either is a trap in WASM.
const NOISE: Error = Error::Invalid("noise past 255 octaves or 16 nested layers");

/// Check the scene before drawing anything: every external slot (in masks, children and noise
/// shape bodies too, visible or not), the rule that a group's transform cannot go with an
/// effect (blur and colour matrix run in the parent's pixel grid, which a transform would bend),
/// the octave limit of every noise source (used or not), and how deep noise layers nest.
pub(crate) fn check(ops: &[Op], ctx: &Ctx) -> Result<(), Error> {
    check_in(ops, ctx, 0)
}

/// [`check`] for `ops` inside `noise` noise layers' shape bodies.
fn check_in(ops: &[Op], ctx: &Ctx, noise: usize) -> Result<(), Error> {
    for op in ops {
        match op {
            Op::External { slot, bounds } => {
                external(ctx, *slot, bounds)?;
            }
            Op::Group {
                opts,
                mask,
                children,
            } => {
                if opts.transform.is_some() && layer::has_effects(opts) {
                    return Err(Error::Invalid("group transform with blur or colour matrix"));
                }
                if let Some(m) = mask {
                    check_in(m, ctx, noise)?;
                }
                check_in(children, ctx, noise)?;
            }
            Op::NoiseLayers { opts, shape } => {
                if noise == MAX_NOISE_DEPTH || opts.sources.iter().any(|s| s.octaves > MAX_OCTAVES)
                {
                    return Err(NOISE);
                }
                check_in(shape, ctx, noise + 1)?
            }
            Op::Tile { opts, children } => {
                if opts.width * opts.height > MAX_TILE_PIXELS {
                    return Err(Error::Invalid("tile over 16777216 pixels"));
                }
                // With no externals: one in a tile is an error.
                check_in(children, &tile_ctx(opts, ctx), noise)?;
            }
            Op::Grain(g) if g.source.octaves > MAX_OCTAVES => return Err(NOISE),
            Op::Fill { .. } | Op::Stroke { .. } | Op::Grain(_) => {}
        }
    }
    Ok(())
}

/// The image for `slot`, checked against the op's bounds (integral, as the decoder ensures).
fn external<'e>(ctx: &Ctx<'_, 'e>, slot: u32, bounds: &Region) -> Result<&'e [u8], Error> {
    let ext = ctx
        .externals
        .get(slot as usize)
        .ok_or(Error::External(slot))?;
    let want = (
        bounds.x as u32,
        bounds.y as u32,
        bounds.w as u32,
        bounds.h as u32,
    );
    let len = (want.2 as usize) * (want.3 as usize) * 4;
    if ext.bounds != want || ext.rgba.len() != len {
        return Err(Error::External(slot));
    }
    Ok(ext.rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The flush as first written, one channel at a time: the reference the four-lane version
    /// must match bit for bit.
    fn flush_reference(f: &mut [[f32; 4]], pm: &mut [u8]) {
        for (o, p) in f.iter_mut().zip(pm.as_chunks_mut::<4>().0) {
            if p[3] == 0 {
                continue;
            }
            let ia = 255 - u32::from(p[3]);
            for k in 0..4 {
                let d = (o[k] * 255.0).round_ties_even().clamp(0.0, 255.0) as u32;
                let v = u32::from(p[k]) + ((d * ia + 255) >> 8);
                o[k] = v.min(255) as f32 / 255.0;
            }
            *p = [0; 4];
        }
    }

    /// `Target::flush` gives the reference's cells and clears the scratch, over every 8-bit alpha
    /// and colour level on top of cells holding exact levels, half levels (the ties), values
    /// between them, values outside 0..1, and NaN (taken as 0, as the reference's clamp and cast
    /// do, on every target), and over a long run of empty pixels and a short tail.
    #[test]
    fn flush_matches_the_per_channel_reference() {
        let mut cells = Vec::new();
        let mut scratch = Vec::new();
        let unders = [
            -0.3f32,
            0.0,
            0.5,
            1.5,
            2.5,
            127.5,
            128.49,
            200.0,
            254.5,
            255.0,
            255.4,
            300.0,
            f32::NAN,
        ];
        for a in 0..=255u8 {
            for c in [0u8, 1, 37, 128, 254, 255] {
                let c = c.min(a);
                for (n, &u) in unders.iter().enumerate() {
                    let v = u / 255.0;
                    cells.push([v, (u + 0.25 * n as f32) / 255.0, 1.0 - v, v * 0.5]);
                    scratch.extend_from_slice(&[c, c / 2, a - c / 3, a]);
                }
            }
        }
        // A run with no alpha (skipped many pixels at a time), then a short tail with some.
        for i in 0..205 {
            cells.push([0.3, 0.2, 0.1, 0.5]);
            scratch.extend_from_slice(if i < 200 { &[0; 4] } else { &[10, 20, 30, 40] });
        }
        let (w, h) = (cells.len() as u32, 1);
        let mut want = cells.clone();
        let mut want_pm = scratch.clone();
        flush_reference(&mut want, &mut want_pm);
        let mut got = cells;
        let mut t = Target {
            pm: crate::geom::PixmapMut::from_bytes(&mut scratch, w, h).unwrap(),
            ox: 0,
            oy: 0,
            scale: 2,
            float: Some(&mut got),
            rows: None,
            uncut: None,
        };
        t.flush();
        assert!(t.pm.data_mut().iter().all(|&b| b == 0));
        for (k, (g, w)) in got.iter().zip(&want).enumerate() {
            assert_eq!(g.map(f32::to_bits), w.map(f32::to_bits), "cell {k}");
        }
    }

    /// Cells nothing has written yet (an empty `Vec`): the flush fills them with what it gives
    /// on cells holding 0, bit for bit, over every 8-bit alpha and colour level, and clears the
    /// scratch. Holds with no 8-bit content too (transparent cells).
    #[test]
    fn flush_onto_fresh_cells_matches_zeroed_cells() {
        let mut scratch = Vec::new();
        for a in 0..=255u8 {
            for c in [0u8, 1, 37, 128, 254, 255] {
                let c = c.min(a);
                scratch.extend_from_slice(&[c, c / 2, a - c / 3, a]);
            }
        }
        // A run of empty pixels (skipped four at a time) and an odd tail.
        scratch.extend_from_slice(&[0; 4 * 9]);
        scratch.extend_from_slice(&[9, 9, 9, 9]);
        let n = scratch.len() / 4;
        for pm in [scratch.clone(), vec![0; scratch.len()]] {
            let run = |cells: Vec<[f32; 4]>| {
                let (mut cells, mut pm) = (cells, pm.clone());
                let mut t = Target {
                    pm: crate::geom::PixmapMut::from_bytes(&mut pm, n as u32, 1).unwrap(),
                    ox: 0,
                    oy: 0,
                    scale: 2,
                    float: Some(&mut cells),
                    rows: None,
                    uncut: None,
                };
                t.flush();
                assert!(t.pm.data_mut().iter().all(|&b| b == 0));
                cells
            };
            let want = run(vec![[0.0; 4]; n]);
            let got = run(Vec::new());
            assert_eq!(got.len(), n);
            for (k, (g, w)) in got.iter().zip(&want).enumerate() {
                assert_eq!(g.map(f32::to_bits), w.map(f32::to_bits), "cell {k}");
            }
        }
    }
}
