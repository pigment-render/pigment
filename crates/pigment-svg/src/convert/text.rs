//! SVG text: `text`, and `tspan` and `a` inside it, laid out with pigment-font the way usvg
//! 0.41 lays it out (the version in resvg-js 2.6, Seedwall's rasteriser), then drawn as one path
//! per span.
//!
//! The steps are usvg's:
//! - whitespace: `xml:space`, tabs and newlines, and the trimming of spaces across text nodes;
//! - positions: `x`, `y`, `dx`, `dy` and `rotate` lists, per character, from the element that
//!   holds the character and its ancestors;
//! - chunks: a new chunk starts at every character with an absolute `x` or `y`; `text-anchor`
//!   applies per chunk;
//! - shaping: each chunk is shaped whole with each of its spans' fonts, and each span keeps its
//!   own glyphs; a character the font lacks comes from the first other font that has it;
//! - spacing: `letter-spacing` after every cluster but the chunk's last, `word-spacing` after
//!   spaces.
//!
//! Not supported (listed in `unsupported`): `textPath`, `tref`, decorations, baseline shifts and
//! alignment, vertical writing, `textLength`, small caps, right-to-left and Indic scripts, and text
//! whose font family matches no font passed in.

use std::rc::Rc;

use pigment_font::{Face, Outline};
use pigment_render::builder::SceneBuilder;
use pigment_render::cmd::{FillRule, Segment, Shape};

use super::{Converter, Dir, PaintSpec, Rect, Style, condition_passed, shape_bounds};
use crate::values::{self, Tf};
use crate::xml::{Kind, NodeId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Anchor {
    Start,
    Middle,
    End,
}

/// A font request: `font-family` as written, style, weight and stretch.
pub(crate) type FontKey = (Option<Rc<str>>, pigment_font::Style, u16, u16);

/// An element that holds text (`text`, `tspan`, `a`), with its style and the text nodes under it.
struct Elem {
    id: NodeId,
    style: Style,
    /// `display` is not none (usvg checks only the element that holds a text node).
    shown: bool,
    /// The range of `nodes` under this element.
    nodes: (usize, usize),
}

/// A text node: its text, the element holding it (an index into the element list), its depth
/// below `text`, and whether `xml:space` preserves its spaces.
struct Node {
    elem: usize,
    text: String,
    depth: usize,
    preserve: bool,
}

/// A run of characters in one span of a chunk (byte offsets in the chunk's text).
struct Span {
    start: usize,
    end: usize,
    elem: usize,
}

struct Chunk {
    x: Option<f64>,
    y: Option<f64>,
    anchor: Anchor,
    text: String,
    spans: Vec<Span>,
}

/// A shaped glyph: its face, id, the byte offset and length of its cluster in the chunk's text,
/// and its offsets and advance in font units.
#[derive(Clone, Copy)]
struct Glyph {
    face: usize,
    id: u16,
    byte: usize,
    len: usize,
    dx: i32,
    dy: i32,
    w: i32,
}

/// Glyphs of one cluster, placed: `glyphs` in the cluster's space, `tf` the cluster's place.
struct Cluster {
    byte: usize,
    c: char,
    advance: f64,
    glyphs: Vec<(usize, u16, Tf)>,
    tf: Tf,
}

/// Collects a glyph outline as path segments in user space.
struct Collect<'a> {
    tf: Tf,
    out: &'a mut Vec<Segment>,
}

impl Outline for Collect<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.tf.apply(x as f64, y as f64);
        self.out.push(Segment::MoveTo(x as f32, y as f32));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.tf.apply(x as f64, y as f64);
        self.out.push(Segment::LineTo(x as f32, y as f32));
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (x1, y1) = self.tf.apply(x1 as f64, y1 as f64);
        let (x, y) = self.tf.apply(x as f64, y as f64);
        self.out
            .push(Segment::QuadTo(x1 as f32, y1 as f32, x as f32, y as f32));
    }
    fn close(&mut self) {
        self.out.push(Segment::Close);
    }
}

impl Converter<'_, '_> {
    /// Lays out and draws a `text` element (its group effects are already open).
    pub(super) fn text(&mut self, b: &mut SceneBuilder, id: NodeId, style: &Style, ctm: Tf) {
        if !style.visible && !self.any_visible_descendant(id) {
            return;
        }
        let mut elems = vec![Elem {
            id,
            style: style.clone(),
            shown: true,
            nodes: (0, 0),
        }];
        let mut nodes = Vec::new();
        let preserve = xml_space(self, id).unwrap_or_else(|| {
            let doc = self.doc;
            let mut p = doc.node(id).parent;
            loop {
                if doc.is_element(p)
                    && let Some(v) = xml_space(self, p)
                {
                    return v;
                }
                if p == 0 {
                    return false;
                }
                p = doc.node(p).parent;
            }
        });
        self.collect(0, 1, preserve, &mut elems, &mut nodes);
        elems[0].nodes = (0, nodes.len());
        for n in &mut nodes {
            n.text = trim_text(&n.text, n.preserve);
        }
        trim_nodes(&mut nodes);
        if nodes.iter().all(|n| n.text.is_empty()) {
            return;
        }
        if let Some(script) = nodes
            .iter()
            .flat_map(|n| n.text.chars())
            .find_map(complex_script)
        {
            self.warn(format!(
                "unsupported {script} text (its shaping is not supported yet)"
            ));
            return;
        }

        // Positions per character: the attribute lists of each element over its characters.
        let counts: Vec<usize> = nodes.iter().map(|n| n.text.chars().count()).collect();
        let total: usize = counts.iter().sum();
        let starts: Vec<usize> = counts
            .iter()
            .scan(0, |a, &c| {
                let s = *a;
                *a += c;
                Some(s)
            })
            .collect();
        let mut pos = vec![[None::<f64>; 4]; total];
        let mut rotate = vec![0.0f64; total];
        let mut last_rotate = 0.0;
        for e in &elems {
            let (n0, n1) = e.nodes;
            let first = starts.get(n0).copied().unwrap_or(total);
            let chars: usize = counts[n0..n1].iter().sum();
            let fs = e.style.font_size;
            for (k, (name, dir)) in [("x", Dir::X), ("y", Dir::Y), ("dx", Dir::X), ("dy", Dir::Y)]
                .into_iter()
                .enumerate()
            {
                if let Some(list) = self.doc.attr(e.id, name).and_then(values::length_list) {
                    for (i, l) in list.iter().take(chars).enumerate() {
                        pos[first + i][k] = Some(self.len(*l, dir, fs));
                    }
                }
            }
            if let Some(list) = self.doc.attr(e.id, "rotate").and_then(values::number_list) {
                for i in 0..chars {
                    if let Some(&a) = list.get(i) {
                        rotate[first + i] = a;
                        last_rotate = a;
                    } else {
                        rotate[first + i] = last_rotate;
                    }
                }
            }
            if self.doc.attr(e.id, "textLength").is_some() {
                self.warn("unsupported textLength");
            }
        }

        // Chunks of spans.
        let mut chunks: Vec<Chunk> = Vec::new();
        let mut c_index = 0;
        for (k, n) in nodes.iter().enumerate() {
            let e = &elems[n.elem];
            if !e.shown || e.style.font_size <= 0.0 {
                c_index += counts[k];
                continue;
            }
            let mut new_span = true;
            for c in n.text.chars() {
                let p = pos[c_index];
                if p[0].is_some() || p[1].is_some() || chunks.is_empty() {
                    chunks.push(Chunk {
                        x: p[0],
                        y: p[1],
                        anchor: e.style.anchor,
                        text: String::new(),
                        spans: Vec::new(),
                    });
                    new_span = true;
                }
                let chunk = chunks.last_mut().unwrap();
                let at = chunk.text.len();
                chunk.text.push(c);
                if new_span {
                    chunk.spans.push(Span {
                        start: at,
                        end: chunk.text.len(),
                        elem: n.elem,
                    });
                } else if let Some(s) = chunk.spans.last_mut() {
                    s.end = chunk.text.len();
                }
                new_span = false;
                c_index += 1;
            }
        }

        // Lay out each chunk: one path per span.
        let mut paths: Vec<(usize, Vec<Segment>)> = Vec::new();
        let (mut last_x, mut last_y) = (0.0, 0.0);
        let mut char_offset = 0;
        for chunk in &chunks {
            let x = chunk.x.unwrap_or(last_x);
            let y = chunk.y.unwrap_or(last_y);
            let fonts: Vec<Option<usize>> = chunk
                .spans
                .iter()
                .map(|s| self.font_for(&elems[s.elem].style))
                .collect();
            let mut clusters = self.clusters(chunk, &fonts, &elems);
            if clusters.is_empty() {
                char_offset += chunk.text.chars().count();
                continue;
            }
            let span_at =
                |byte: usize| chunk.spans.iter().find(|s| byte >= s.start && byte < s.end);
            let spacing = |s: &Span, l: values::Length| {
                let st = &elems[s.elem].style;
                self.len(l, Dir::X, st.font_size)
            };
            if chunk
                .spans
                .iter()
                .any(|s| spacing(s, elems[s.elem].style.letter_spacing) != 0.0)
            {
                let n = clusters.len();
                for (i, cl) in clusters.iter_mut().enumerate() {
                    if !spaces_letters(cl.c) {
                        continue;
                    }
                    if let Some(s) = span_at(cl.byte) {
                        if i != n - 1 {
                            cl.advance += spacing(s, elems[s.elem].style.letter_spacing);
                        }
                        if !(cl.advance > 0.0 && cl.advance.is_finite()) {
                            cl.advance = 0.0;
                            cl.glyphs.clear();
                        }
                    }
                }
            }
            if chunk
                .spans
                .iter()
                .any(|s| spacing(s, elems[s.elem].style.word_spacing) != 0.0)
            {
                for cl in clusters.iter_mut() {
                    if matches!(
                        cl.c as u32,
                        0x20 | 0xA0 | 0x1361 | 0x10100 | 0x10101 | 0x1039F | 0x1091F
                    ) && let Some(s) = span_at(cl.byte)
                    {
                        cl.advance += spacing(s, elems[s.elem].style.word_spacing);
                    }
                }
            }
            let width: f64 = clusters.iter().map(|c| c.advance).sum();
            let mut cx = match chunk.anchor {
                Anchor::Start => 0.0,
                Anchor::Middle => -width / 2.0,
                Anchor::End => -width,
            };
            let mut cy = 0.0;
            for cl in clusters.iter_mut() {
                let cp = char_offset + chunk.text[..cl.byte].chars().count();
                if let Some(p) = pos.get(cp) {
                    cx += p[2].unwrap_or(0.0);
                    cy += p[3].unwrap_or(0.0);
                }
                cl.tf = Tf::translate(cx, cy);
                if let Some(&a) = rotate.get(cp).filter(|a| **a != 0.0) {
                    let (s, c) = a.to_radians().sin_cos();
                    cl.tf = cl.tf.mul(&Tf([c, s, -s, c, 0.0, 0.0]));
                }
                cx += cl.advance;
            }
            let span_tf = Tf::translate(x, y);
            for (si, s) in chunk.spans.iter().enumerate() {
                if fonts[si].is_none() || !elems[s.elem].style.visible {
                    continue;
                }
                let mut segs = Vec::new();
                for cl in clusters
                    .iter()
                    .filter(|c| c.byte >= s.start && c.byte < s.end)
                {
                    let base = span_tf.mul(&cl.tf);
                    for &(face, g, tf) in &cl.glyphs {
                        let mut out = Collect {
                            tf: base.mul(&tf),
                            out: &mut segs,
                        };
                        self.fonts[face].outline(g, &mut out);
                    }
                }
                if !segs.is_empty() {
                    paths.push((s.elem, segs));
                }
            }
            char_offset += chunk.text.chars().count();
            last_x = x + cx;
            last_y = y + cy;
        }

        // The object bounding box for paint servers: the glyph outlines' box (usvg uses the
        // font metrics' box).
        let url = paths.iter().any(|(e, _)| {
            let s = &elems[*e].style;
            matches!(s.fill, PaintSpec::Url(..)) || matches!(s.stroke, PaintSpec::Url(..))
        });
        let bbox = if url {
            self.note("objectBoundingBox paint on text uses the glyph outlines' box");
            paths.iter().fold(None, |r: Option<Rect>, (_, segs)| {
                let shape = Shape::Path {
                    fill_rule: FillRule::NonZero,
                    segments: segs.clone(),
                };
                match shape_bounds(&shape, &Tf::IDENTITY) {
                    Some(bb) => Some(Rect::union(r, bb)),
                    None => r,
                }
            })
        } else {
            None
        };
        for (e, segments) in paths {
            let mut st = elems[e].style.clone();
            // The fill rule does not apply to text.
            st.fill_rule = FillRule::NonZero;
            let shape = Shape::Path {
                fill_rule: FillRule::NonZero,
                segments,
            };
            self.draw_shape(b, shape, &st, ctm, true, 1.0, bbox);
        }
    }

    /// Whether any element inside `id` sets `visibility` back to visible (a hidden `text` can
    /// hold a visible `tspan`).
    fn any_visible_descendant(&self, id: NodeId) -> bool {
        let doc = self.doc;
        doc.children(id).any(|c| {
            doc.is_element(c)
                && (doc.attr(c, "visibility").is_some()
                    || doc.attr(c, "style").is_some()
                    || self.any_visible_descendant(c))
        })
    }

    /// The text nodes under `elems[ei]`, and the elements holding them, in document order.
    fn collect(
        &mut self,
        ei: usize,
        depth: usize,
        preserve: bool,
        elems: &mut Vec<Elem>,
        nodes: &mut Vec<Node>,
    ) {
        let doc = self.doc;
        let id = elems[ei].id;
        let mut last_text = false;
        for c in doc.children(id) {
            if let Kind::Text(t) = &doc.node(c).kind {
                match nodes.last_mut() {
                    Some(n) if last_text && n.elem == ei => n.text.push_str(t),
                    _ => nodes.push(Node {
                        elem: ei,
                        text: t.to_string(),
                        depth,
                        preserve,
                    }),
                }
                last_text = true;
                continue;
            }
            last_text = false;
            if !doc.is_element(c) {
                continue;
            }
            match doc.name(c) {
                "tspan" | "a" => {
                    let style = self.style(c, &elems[ei].style);
                    let shown = style.display && condition_passed(doc, c);
                    let p = xml_space(self, c).unwrap_or(preserve);
                    let first = nodes.len();
                    elems.push(Elem {
                        id: c,
                        style,
                        shown,
                        nodes: (first, first),
                    });
                    let me = elems.len() - 1;
                    self.collect(me, depth + 1, p, elems, nodes);
                    elems[me].nodes.1 = nodes.len();
                }
                "textPath" => self.warn("unsupported textPath"),
                "tref" => self.warn("unsupported tref"),
                _ => {}
            }
        }
    }

    /// The face for a style's font request (CSS font matching over the fonts passed in, as
    /// fontdb does), or none, with a warning.
    fn font_for(&mut self, st: &Style) -> Option<usize> {
        let key: FontKey = (
            st.font_family.clone(),
            st.font_style,
            st.font_weight,
            st.font_stretch,
        );
        if let Some(v) = self.font_cache.get(&key) {
            return *v;
        }
        let fams = st.font_family.as_deref().map(families).unwrap_or_default();
        let found = fams
            .iter()
            .map(String::as_str)
            // usvg's fallback: the generic serif family.
            .chain(["Times New Roman"])
            .find_map(|name| {
                let cands: Vec<usize> = (0..self.fonts.len())
                    .filter(|&i| {
                        self.fonts[i]
                            .families()
                            .iter()
                            .any(|f| f.eq_ignore_ascii_case(name))
                    })
                    .collect();
                best_match(
                    self.fonts,
                    &cands,
                    st.font_style,
                    st.font_weight,
                    st.font_stretch,
                )
            });
        if found.is_none() {
            let what = st.font_family.as_deref().unwrap_or("(none)");
            self.warn(format!(
                "text in font-family `{what}`, which matches no font passed in"
            ));
        }
        self.font_cache.insert(key, found);
        found
    }

    /// Shapes a chunk with each span's font and keeps each span's own glyphs (usvg's
    /// `process_chunk`), then places the glyphs of each cluster.
    fn clusters(&mut self, chunk: &Chunk, fonts: &[Option<usize>], elems: &[Elem]) -> Vec<Cluster> {
        let mut glyphs: Vec<Glyph> = Vec::new();
        let mut first: Option<(usize, bool)> = None;
        for (si, s) in chunk.spans.iter().enumerate() {
            let Some(face) = fonts[si] else { continue };
            let kerning = elems[s.elem].style.kerning;
            if first.is_none() {
                glyphs = self.shape_fallback(&chunk.text, face, kerning);
                first = Some((face, kerning));
                continue;
            }
            if first == Some((face, kerning)) {
                continue; // The same glyphs.
            }
            let tmp = self.shape_fallback(&chunk.text, face, kerning);
            let mut it = tmp.into_iter();
            while let Some(g) = it.next() {
                if !(g.byte >= s.start && g.byte < s.end) {
                    continue;
                }
                let Some(idx) = glyphs.iter().position(|x| x.byte == g.byte) else {
                    continue;
                };
                let prev = glyphs[idx].len;
                if prev < g.len {
                    for _ in 1..g.len {
                        if idx + 1 < glyphs.len() {
                            glyphs.remove(idx + 1);
                        }
                    }
                } else if prev > g.len {
                    for j in 1..prev {
                        if let Some(n) = it.next() {
                            glyphs.insert((idx + j).min(glyphs.len()), n);
                        }
                    }
                }
                glyphs[idx] = g;
            }
        }
        let mut out = Vec::new();
        let mut i = 0;
        while i < glyphs.len() {
            let byte = glyphs[i].byte;
            let mut j = i;
            while j < glyphs.len() && glyphs[j].byte == byte {
                j += 1;
            }
            let span = chunk.spans.iter().find(|s| byte >= s.start && byte < s.end);
            if let Some(s) = span {
                let fs = elems[s.elem].style.font_size;
                let mut x = 0.0;
                let mut width: f64 = 0.0;
                let mut placed = Vec::new();
                for g in &glyphs[i..j] {
                    let sx = fs / self.fonts[g.face].units_per_em() as f64;
                    let tf = Tf([sx, 0.0, 0.0, -sx, sx * (x + g.dx as f64), -sx * g.dy as f64]);
                    placed.push((g.face, g.id, tf));
                    x += g.w as f64;
                    width = width.max(g.w as f64 * sx);
                }
                let c = chunk.text[byte..].chars().next().unwrap_or(' ');
                out.push(Cluster {
                    byte,
                    c,
                    advance: width,
                    glyphs: placed,
                    tf: Tf::IDENTITY,
                });
            }
            i = j;
        }
        out
    }

    /// Shapes text with a face, filling characters it lacks from the other fonts (usvg's
    /// `shape_text`). Characters no font has are drawn as the font's missing glyph and listed.
    fn shape_fallback(&mut self, text: &str, face: usize, kerning: bool) -> Vec<Glyph> {
        let mut glyphs = shape(self.fonts, text, face, kerning);
        let mut used = vec![face];
        while let Some(missing) = glyphs.iter().find(|g| g.id == 0) {
            let c = text[missing.byte..].chars().next().unwrap_or(' ');
            let base = &self.fonts[face];
            let fallback = (0..self.fonts.len()).find(|&i| {
                let f = &self.fonts[i];
                !used.contains(&i)
                    && !(f.style() != base.style()
                        && f.weight() != base.weight()
                        && f.stretch() != base.stretch())
                    && f.glyph_index(c).is_some()
            });
            let Some(fb) = fallback else { break };
            let other = shape(self.fonts, text, fb, kerning);
            if other.iter().all(|g| g.id != 0) {
                glyphs = other;
                break;
            }
            if other.len() != glyphs.len() {
                break;
            }
            for (g, o) in glyphs.iter_mut().zip(&other) {
                if g.id == 0 && o.id != 0 {
                    *g = *o;
                }
            }
            used.push(fb);
        }
        for g in &glyphs {
            if g.id == 0 {
                let c = text[g.byte..].chars().next().unwrap_or(' ');
                self.warn(format!(
                    "no font passed in has the character U+{:04X}",
                    c as u32
                ));
            }
        }
        glyphs
    }
}

fn shape(fonts: &[Face], text: &str, face: usize, kerning: bool) -> Vec<Glyph> {
    let s = fonts[face].shape(text, kerning);
    (0..s.len())
        .map(|i| {
            let g = &s[i];
            let start = g.cluster as usize;
            let end = s.get(i + 1).map_or(text.len(), |n| n.cluster as usize);
            Glyph {
                face,
                id: g.glyph,
                byte: start,
                len: end.saturating_sub(start),
                dx: g.x_offset,
                dy: g.y_offset,
                w: g.x_advance,
            }
        })
        .collect()
}

/// `xml:space` on an element: Some(true) for preserve, Some(false) for any other value.
fn xml_space(c: &Converter, id: NodeId) -> Option<bool> {
    c.doc.attr(id, "xml:space").map(|v| v == "preserve")
}

/// Newlines and tabs to spaces; runs of spaces to one unless preserved (usvg's `trim_text`).
fn trim_text(t: &str, preserve: bool) -> String {
    let mut s = String::with_capacity(t.len());
    let mut prev = '0';
    for c in t.chars() {
        let c = if matches!(c, '\r' | '\n' | '\t') {
            ' '
        } else {
            c
        };
        if !preserve && c == ' ' && prev == ' ' {
            continue;
        }
        prev = c;
        s.push(c);
    }
    s
}

fn drop_first_space(s: &mut String) {
    if s.starts_with(' ') {
        s.remove(0);
    }
}

fn drop_last_space(s: &mut String) {
    if s.ends_with(' ') {
        s.pop();
    }
}

/// Spaces trimmed across a text element's nodes (usvg's `trim_text_nodes`, which follows
/// Chrome).
fn trim_nodes(nodes: &mut [Node]) {
    if nodes.len() == 1 {
        let n = &mut nodes[0];
        if !n.preserve {
            if n.text == " " {
                n.text.clear();
            } else if n.text.len() > 1 {
                drop_first_space(&mut n.text);
                drop_last_space(&mut n.text);
            }
        }
        return;
    }
    if nodes.len() < 2 {
        return;
    }
    let len = nodes.len() - 1;
    let mut last_non_empty: Option<usize> = None;
    for i in 0..len {
        let mut n1 = i;
        let n2 = i + 1;
        if nodes[n1].text.is_empty()
            && let Some(n) = last_non_empty
        {
            n1 = n;
        }
        let (d1, d2) = (nodes[i].depth, nodes[n2].depth);
        let (p1, p2) = (nodes[n1].preserve, nodes[n2].preserve);
        let b1 = nodes[n1].text.as_bytes();
        let b2 = nodes[n2].text.as_bytes();
        let (c1, c2, c3, c4) = (
            b1.first().copied(),
            b1.last().copied(),
            b2.first().copied(),
            b2.last().copied(),
        );
        if d1 < d2 {
            if c3 == Some(b' ') && !p2 {
                drop_first_space(&mut nodes[n2].text);
            }
        } else if c2 == Some(b' ') && c2 == c3 {
            if !p1 && !p2 {
                drop_last_space(&mut nodes[n1].text);
            } else if p1 && !p2 {
                drop_first_space(&mut nodes[n2].text);
            }
        }
        let is_first = i == 0;
        let is_last = i == len - 1;
        if is_first && c1 == Some(b' ') && !p1 && !nodes[n1].text.is_empty() {
            drop_first_space(&mut nodes[n1].text);
        } else if is_last && c4 == Some(b' ') && !nodes[n2].text.is_empty() && !p2 {
            drop_last_space(&mut nodes[n2].text);
        }
        if is_last && c2 == Some(b' ') && !nodes[n1].text.is_empty() && nodes[n2].text.is_empty() {
            drop_last_space(&mut nodes[n1].text);
        }
        if !nodes[n1].text.trim().is_empty() {
            last_non_empty = Some(n1);
        }
    }
}

/// `font-family` as a list of names: quoted strings, and unquoted words joined by one space.
/// The generic families are resvg-js's defaults for them.
fn families(v: &str) -> Vec<String> {
    v.split(',')
        .filter_map(|f| {
            let f = f.trim();
            let unquoted = f
                .strip_prefix('"')
                .and_then(|r| r.strip_suffix('"'))
                .or_else(|| f.strip_prefix('\'').and_then(|r| r.strip_suffix('\'')));
            let name = match unquoted {
                Some(q) => q.to_string(),
                None => match f {
                    "serif" => "Times New Roman".into(),
                    "sans-serif" => "Arial".into(),
                    "cursive" => "Comic Sans MS".into(),
                    "fantasy" => "Impact".into(),
                    "monospace" => "Courier New".into(),
                    _ => f.split_ascii_whitespace().collect::<Vec<_>>().join(" "),
                },
            };
            (!name.is_empty()).then_some(name)
        })
        .collect()
}

/// CSS font matching among candidates of one family: stretch, then style, then weight (fontdb's
/// `find_best_match`).
fn best_match(
    fonts: &[Face],
    cands: &[usize],
    style: pigment_font::Style,
    weight: u16,
    stretch: u16,
) -> Option<usize> {
    use pigment_font::Style as S;
    if cands.is_empty() {
        return None;
    }
    let mut set: Vec<usize> = cands.to_vec();
    let st = |i: usize| fonts[i].stretch() as i32;
    let q = stretch as i32;
    let pick_stretch = if set.iter().any(|&i| st(i) == q) {
        q
    } else if q <= 5 {
        set.iter()
            .filter(|&&i| st(i) < q)
            .min_by_key(|&&i| q - st(i))
            .or_else(|| set.iter().min_by_key(|&&i| st(i) - q))
            .map(|&i| st(i))?
    } else {
        set.iter()
            .filter(|&&i| st(i) > q)
            .min_by_key(|&&i| st(i) - q)
            .or_else(|| set.iter().min_by_key(|&&i| q - st(i)))
            .map(|&i| st(i))?
    };
    set.retain(|&i| st(i) == pick_stretch);
    let prefs = match style {
        S::Italic => [S::Italic, S::Oblique, S::Normal],
        S::Oblique => [S::Oblique, S::Italic, S::Normal],
        S::Normal => [S::Normal, S::Oblique, S::Italic],
    };
    let pick_style = *prefs
        .iter()
        .find(|p| set.iter().any(|&i| fonts[i].style() == **p))?;
    set.retain(|&i| fonts[i].style() == pick_style);
    let w = |i: usize| fonts[i].weight() as i32;
    let q = weight as i32;
    let pick_weight = if set.iter().any(|&i| w(i) == q) {
        q
    } else if (400..450).contains(&q) && set.iter().any(|&i| w(i) == 500) {
        500
    } else if (450..=500).contains(&q) && set.iter().any(|&i| w(i) == 400) {
        400
    } else if q <= 500 {
        set.iter()
            .filter(|&&i| w(i) <= q)
            .min_by_key(|&&i| q - w(i))
            .or_else(|| set.iter().min_by_key(|&&i| w(i) - q))
            .map(|&i| w(i))?
    } else {
        set.iter()
            .filter(|&&i| w(i) >= q)
            .min_by_key(|&&i| w(i) - q)
            .or_else(|| set.iter().min_by_key(|&&i| q - w(i)))
            .map(|&i| w(i))?
    };
    set.into_iter().find(|&i| w(i) == pick_weight)
}

/// Whether `letter-spacing` applies to a character's script (not to cursive scripts; usvg's
/// list).
fn spaces_letters(c: char) -> bool {
    !matches!(c as u32, 0x0600..=0x08FF | 0x0900..=0x0A7F | 0x1680..=0x169F | 0x1800..=0x18AF | 0xA800..=0xA82F | 0xA840..=0xA87F | 0xA8E0..=0xA8FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF)
}

/// The script group of a character the shaper does not cover yet, if it is one.
fn complex_script(c: char) -> Option<&'static str> {
    match c as u32 {
        0x0900..=0x097F | 0xA8E0..=0xA8FF => Some("Devanagari"),
        0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF => Some("right-to-left"),
        0x0980..=0x0DFF => Some("Indic"),
        0x0E00..=0x0FFF | 0x1000..=0x109F | 0x1780..=0x17FF | 0x1100..=0x11FF => {
            Some("complex-script")
        }
        _ => None,
    }
}
