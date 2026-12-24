//! `pattern` paint: the tile's content drawn once and repeated (`pigment_render::cmd::TileOpts`),
//! inside a group masked by the shape.
//!
//! The tile follows resvg 0.41 (Seedwall's rasteriser), which renders the tile into a pixmap of
//! `round(width x sx)` by `round(height x sy)` pixels (sx, sy: the scale of the path's transform
//! times `patternTransform`, as tiny-skia measures it) and repeats that pixmap: so the period in
//! pattern space is `round(width x sx) / sx`, not quite `width`, and the content is cut to it,
//! whatever `overflow` says.
//!
//! usvg's rules: `patternUnits` (default objectBoundingBox) for x, y, width and height,
//! `patternContentUnits` (default userSpaceOnUse; ignored with a `viewBox`), `viewBox` with
//! `preserveAspectRatio`, `patternTransform`, and every attribute and the content inherited along
//! the `href` chain. A pattern with no size or no content paints nothing.

use pigment_render::builder::SceneBuilder;
use pigment_render::cmd::{GroupOpts, MAX_TILE_PIXELS, Region, TileOpts};

use super::{CONTAINER_LIMIT, Converter, Rect, view_box_tf};
use crate::values::{self, Tf, Unit};
use crate::xml::NodeId;

impl Converter<'_, '_> {
    /// Paints the shape `mask` draws (in device space, as it would be drawn) with pattern `pid`:
    /// `area` is the painted region in the user space `ctm` maps to the device (the shape's
    /// bounds, grown by the stroke), `bbox` the object bounding box. No `mask`: the whole canvas.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn pattern(
        &mut self,
        b: &mut SceneBuilder,
        pid: NodeId,
        opacity: f64,
        bbox: Option<Rect>,
        area: Rect,
        ctm: Tf,
        mask: Option<&dyn Fn(&mut SceneBuilder)>,
    ) {
        let doc = self.doc;
        if self.patterns.contains(&pid) {
            self.note("pattern that paints with itself skipped");
            return;
        }
        // A link to anything but a pattern drops the pattern, as in usvg.
        let (chain, true) = self.href_chain(pid, &["pattern"]) else {
            return;
        };
        let attr = |name: &str| chain.iter().find_map(|&p| doc.attr(p, name));
        let Some(content) = chain
            .iter()
            .copied()
            .find(|&p| doc.children(p).any(|c| doc.is_element(c)))
        else {
            return;
        };
        let bbox_units = attr("patternUnits") != Some("userSpaceOnUse");
        let content_bbox = attr("patternContentUnits") == Some("objectBoundingBox");
        let view_box = chain.iter().find_map(|&p| self.view_box(p));
        let bb = bbox.filter(|r| r.w() > 0.0 && r.h() > 0.0);
        if (bbox_units || (content_bbox && view_box.is_none())) && bb.is_none() {
            return;
        }
        let pstyle = self.style_of(pid);
        let fs = pstyle.font_size;
        // Without a bounding box, only user-space lengths are read (the return above).
        let ubb = bb.unwrap_or(Rect::new(0.0, 0.0, 1.0, 1.0));
        let len = |name: &str, dir: super::Dir, side: f64| -> f64 {
            match attr(name).and_then(values::length) {
                None => 0.0,
                Some(l) if !bbox_units => self.len(l, dir, fs),
                Some(l) if l.unit == Unit::Percent => l.value / 100.0 * side,
                Some(l) => self.abs_len(l, fs) * side,
            }
        };
        let (mut x, w) = (
            len("x", super::Dir::X, ubb.w()),
            len("width", super::Dir::X, ubb.w()),
        );
        let (mut y, h) = (
            len("y", super::Dir::Y, ubb.h()),
            len("height", super::Dir::Y, ubb.h()),
        );
        if bbox_units {
            x += ubb.x0;
            y += ubb.y0;
        }
        if !(w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite() && x.is_finite() && y.is_finite())
        {
            return;
        }
        // A malformed or singular patternTransform counts as none (as gradientTransform).
        let pt = attr("patternTransform")
            .and_then(values::transform)
            .filter(|t| t.det() != 0.0 && t.det().is_finite())
            .unwrap_or(Tf::IDENTITY);
        // Half a pixel is the least resvg rounds up to a tile.
        let base = ctm.mul(&pt);
        let (sx, sy) = (base.0[0].hypot(base.0[2]), base.0[1].hypot(base.0[3]));
        if !(w * sx >= 0.5 && h * sy >= 0.5) {
            return;
        }
        let rect = [x, y, w, h].map(|v| v as f32);
        let Some((tile, scale)) = TileOpts::for_pattern(&ctm.to_matrix(), &pt.to_matrix(), rect)
            .filter(|(t, _)| t.width * t.height <= MAX_TILE_PIXELS)
        else {
            self.warn("unsupported pattern: a tile over 8192 pixels a side or 16 megapixels");
            return;
        };
        let inner = match view_box {
            Some(vb) => view_box_tf(vb, attr("preserveAspectRatio").unwrap_or("xMidYMid"), w, h),
            None if content_bbox => Tf::scale(ubb.w(), ubb.h()),
            None => Tf::IDENTITY,
        };
        // The device area the shape can paint, cut to the canvas.
        let (cw, ch) = (f64::from(b.width()), f64::from(b.height()));
        let dev = area.transformed(&ctm);
        let (dx0, dy0, dx1, dy1) = (
            dev.x0.max(0.0),
            dev.y0.max(0.0),
            dev.x1.min(cw),
            dev.y1.min(ch),
        );
        if !(dx0 < dx1 && dy0 < dy1) {
            return;
        }
        // A group, its mask body and the tile.
        if self.containers + 3 > CONTAINER_LIMIT {
            self.warn("patterns nest too deep; the innermost are dropped");
            return;
        }
        let cstyle = if content == pid {
            pstyle
        } else {
            self.style_of(content)
        };
        let tile = TileOpts {
            opacity: opacity as f32,
            ..tile
        };
        let tf = Tf::scale(f64::from(scale[0]), f64::from(scale[1])).mul(&inner);
        self.patterns.push(pid);
        self.containers += 3;
        let mut draw = |b: &mut SceneBuilder| {
            b.tile(tile, |b| self.children(b, content, &cstyle, tf));
        };
        if mask.is_some() {
            // The layer holds the shape only, with a pixel for its antialiasing.
            let (x0, y0) = ((dx0 - 1.0).floor().max(0.0), (dy0 - 1.0).floor().max(0.0));
            let (x1, y1) = ((dx1 + 1.0).ceil().min(cw), (dy1 + 1.0).ceil().min(ch));
            let opts = GroupOpts {
                region: Some(Region {
                    x: x0 as f32,
                    y: y0 as f32,
                    w: (x1 - x0) as f32,
                    h: (y1 - y0) as f32,
                }),
                ..GroupOpts::default()
            };
            b.group(opts, mask, draw);
        } else {
            draw(b);
        }
        self.containers -= 3;
        self.patterns.pop();
    }
}
