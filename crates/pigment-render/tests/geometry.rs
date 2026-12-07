//! Geometry and paints, rendered through the public `render` and compared with resvg rendering
//! the equivalent hand-written SVG (see `common` for the fidelity bar).

mod common;

use common::{Region, assert_matches_svg, pixel};
use pigment_render::builder::SceneBuilder;
use pigment_render::cmd::{
    ColorSpace, DrawOpts, FillRule, GrainOpts, GroupOpts, LineCap, LineJoin, Matrix, NoiseKind,
    NoiseSource, Paint, Region as CmdRegion, Segment, Shape, Spread, Stop, StrokeStyle,
};
use pigment_render::{Error, External, Image, Quality, render};

/// `#rrggbb` as a straight-alpha colour with alpha `a`.
fn hex(rgb: u32, a: f32) -> [f32; 4] {
    let c = |s: u32| ((rgb >> s) & 0xff) as f32 / 255.0;
    [c(16), c(8), c(0), a]
}

fn exact(b: SceneBuilder) -> Image {
    render(&b.finish(), Quality::Exact, &[]).expect("renders")
}

/// SVG's `rotate(deg cx cy)`.
fn rotate(deg: f32, cx: f32, cy: f32) -> Matrix {
    let (s, c) = deg.to_radians().sin_cos();
    [c, s, -s, c, cx - c * cx + s * cy, cy - s * cx - c * cy]
}

fn opts(opacity: f32, transform: Option<Matrix>) -> DrawOpts {
    DrawOpts { opacity, transform }
}

fn stop(offset: f32, color: [f32; 4]) -> Stop {
    Stop { offset, color }
}

#[test]
fn solid_rect() {
    let mut b = SceneBuilder::new(96, 80);
    b.fill(
        Shape::Rect {
            x: 10.5,
            y: 8.25,
            w: 40.0,
            h: 30.5,
            rx: 0.0,
        },
        Paint::Solid(hex(0x3399e5, 0.8)),
        opts(0.75, None),
    );
    b.fill(
        Shape::Rect {
            x: 30.0,
            y: 30.0,
            w: 55.5,
            h: 40.0,
            rx: 9.0,
        },
        Paint::Solid(hex(0xe5662b, 1.0)),
        DrawOpts::default(),
    );
    let img = exact(b);
    assert_eq!(
        (img.width, img.height, img.rgba.len()),
        (96, 80, 96 * 80 * 4)
    );
    assert_matches_svg(
        "solid_rect",
        &img,
        r##"<rect x="10.5" y="8.25" width="40" height="30.5" fill="#3399e5" fill-opacity="0.8" opacity="0.75"/>
            <rect x="30" y="30" width="55.5" height="40" rx="9" fill="#e5662b"/>"##,
        Region::around(10.5, 8.25, 85.5, 70.0, 2),
    );
    // Premultiplied: an inside pixel of the translucent rect has rgb <= a.
    let p = pixel(&img, 15, 12);
    assert!(
        p[3] > 0 && p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3],
        "{p:?}"
    );
}

#[test]
fn ellipse_edge_antialias() {
    let mut b = SceneBuilder::new(80, 64);
    b.fill(
        Shape::Ellipse {
            cx: 38.3,
            cy: 30.7,
            rx: 30.5,
            ry: 18.25,
        },
        Paint::Solid(hex(0x22aa55, 1.0)),
        DrawOpts::default(),
    );
    let img = exact(b);
    assert_matches_svg(
        "ellipse_edge_antialias",
        &img,
        r##"<ellipse cx="38.3" cy="30.7" rx="30.5" ry="18.25" fill="#22aa55"/>"##,
        Region::around(7.8, 12.45, 68.8, 48.95, 2),
    );
    // The edge is antialiased: some pixels are partly covered.
    assert!(img.rgba.chunks(4).any(|p| p[3] > 0 && p[3] < 255));
}

/// Small circles and rounded corners far from the origin: their curves must be the cubics usvg
/// makes from arcs (in f64), or sub-pixel shapes cover pixels differently.
#[test]
fn small_curves_far_from_origin_match_usvg() {
    let (w, h) = (480u32, 270u32);
    let dots = [
        (397.51617f32, 163.40799f32, 0.6768667f32),
        (350.41364, 8.691133, 0.8784641),
        (261.63898, 7.5819616, 0.8483547),
        (108.772766, 0.49670628, 0.16200018),
        (441.27, 233.9, 1.37),
    ];
    let mut b = SceneBuilder::new(w, h);
    let mut svg = String::new();
    for &(cx, cy, r) in &dots {
        b.fill(
            Shape::Ellipse {
                cx,
                cy,
                rx: r,
                ry: r,
            },
            Paint::Solid(hex(0xfff4e8, 1.0)),
            DrawOpts::default(),
        );
        svg.push_str(&format!(
            r##"<ellipse cx="{cx}" cy="{cy}" rx="{r}" ry="{r}" fill="#fff4e8"/>"##
        ));
    }
    b.fill(
        Shape::Rect {
            x: 301.3,
            y: 201.7,
            w: 3.1,
            h: 2.3,
            rx: 0.9,
        },
        Paint::Solid(hex(0x88ccff, 1.0)),
        DrawOpts::default(),
    );
    svg.push_str(
        r##"<rect x="301.3" y="201.7" width="3.1" height="2.3" rx="0.9" fill="#88ccff"/>"##,
    );
    let img = exact(b);
    let f = assert_matches_svg(
        "small_curves_far_from_origin",
        &img,
        &svg,
        Region::all(w, h),
    );
    assert_eq!(f.max_err, 0, "same cubics as usvg: {f}");
}

#[test]
fn evenodd_hole() {
    let square = |x: f32, y: f32, s: f32| {
        vec![
            Segment::MoveTo(x, y),
            Segment::LineTo(x + s, y),
            Segment::LineTo(x + s, y + s),
            Segment::LineTo(x, y + s),
            Segment::Close,
        ]
    };
    let rings = |x: f32| {
        let mut s = square(x, 8.0, 40.0);
        s.extend(square(x + 10.0, 18.0, 20.0));
        s
    };
    let mut b = SceneBuilder::new(112, 56);
    b.fill(
        Shape::Path {
            fill_rule: FillRule::EvenOdd,
            segments: rings(6.0),
        },
        Paint::Solid(hex(0x7733cc, 1.0)),
        DrawOpts::default(),
    );
    b.fill(
        Shape::Path {
            fill_rule: FillRule::NonZero,
            segments: rings(60.0),
        },
        Paint::Solid(hex(0x7733cc, 1.0)),
        DrawOpts::default(),
    );
    let img = exact(b);
    assert_matches_svg(
        "evenodd_hole",
        &img,
        r##"<path fill-rule="evenodd" fill="#7733cc" d="M6 8H46V48H6Z M16 18H36V38H16Z"/>
            <path fill-rule="nonzero" fill="#7733cc" d="M60 8H100V48H60Z M70 18H90V38H70Z"/>"##,
        Region::around(6.0, 8.0, 100.0, 48.0, 2),
    );
    assert_eq!(pixel(&img, 26, 28)[3], 0, "evenodd leaves a hole");
    assert_eq!(pixel(&img, 80, 28)[3], 255, "nonzero fills it");
}

#[test]
fn dash_with_offset() {
    let mut b = SceneBuilder::new(120, 80);
    b.stroke(
        Shape::Path {
            fill_rule: FillRule::NonZero,
            segments: vec![
                Segment::MoveTo(10.0, 15.0),
                Segment::LineTo(100.0, 20.0),
                Segment::QuadTo(115.0, 45.0, 80.0, 55.0),
                Segment::CubicTo(60.0, 75.0, 30.0, 40.0, 12.0, 66.0),
            ],
        },
        Paint::Solid(hex(0xcc2244, 1.0)),
        StrokeStyle {
            width: 4.0,
            dash: vec![9.0, 4.0, 2.5],
            dash_offset: 5.5,
            cap: LineCap::Round,
            join: LineJoin::Bevel,
        },
        DrawOpts::default(),
    );
    b.stroke(
        Shape::Ellipse {
            cx: 60.0,
            cy: 40.0,
            rx: 20.0,
            ry: 12.0,
        },
        Paint::Solid(hex(0x1155ee, 0.9)),
        StrokeStyle {
            width: 2.5,
            dash: vec![6.0, 3.0],
            dash_offset: -2.0,
            cap: LineCap::Square,
            join: LineJoin::Miter,
        },
        DrawOpts::default(),
    );
    let img = exact(b);
    assert_matches_svg(
        "dash_with_offset",
        &img,
        r##"<path d="M10 15L100 20Q115 45 80 55C60 75 30 40 12 66" fill="none" stroke="#cc2244"
                  stroke-width="4" stroke-dasharray="9 4 2.5" stroke-dashoffset="5.5"
                  stroke-linecap="round" stroke-linejoin="bevel"/>
            <ellipse cx="60" cy="40" rx="20" ry="12" fill="none" stroke="#1155ee" stroke-opacity="0.9"
                  stroke-width="2.5" stroke-dasharray="6 3" stroke-dashoffset="-2"
                  stroke-linecap="square"/>"##,
        Region::around(8.0, 10.0, 112.0, 70.0, 2),
    );
}

#[test]
fn linear_gradient() {
    let paint = |spread| Paint::Linear {
        x1: 10.0,
        y1: 0.0,
        x2: 40.0,
        y2: 10.0,
        spread,
        transform: Some([1.0, 0.2, 0.0, 1.0, 2.0, 0.0]),
        stops: vec![
            stop(0.0, hex(0xff0000, 1.0)),
            stop(0.4, hex(0x00ff00, 0.5)),
            stop(1.0, hex(0x0000ff, 1.0)),
        ],
    };
    let mut b = SceneBuilder::new(128, 64);
    b.fill(
        Shape::Rect {
            x: 4.0,
            y: 4.0,
            w: 120.0,
            h: 26.0,
            rx: 0.0,
        },
        paint(Spread::Pad),
        DrawOpts::default(),
    );
    b.fill(
        Shape::Rect {
            x: 4.0,
            y: 34.0,
            w: 120.0,
            h: 26.0,
            rx: 0.0,
        },
        paint(Spread::Reflect),
        opts(0.6, None),
    );
    let img = exact(b);
    let grad = |id: &str, spread: &str| {
        format!(
            r##"<linearGradient id="{id}" gradientUnits="userSpaceOnUse" x1="10" y1="0" x2="40" y2="10"
                     spreadMethod="{spread}" gradientTransform="matrix(1 0.2 0 1 2 0)">
                  <stop offset="0" stop-color="#ff0000"/>
                  <stop offset="0.4" stop-color="#00ff00" stop-opacity="0.5"/>
                  <stop offset="1" stop-color="#0000ff"/>
                </linearGradient>"##
        )
    };
    let body = format!(
        r#"<defs>{}{}</defs>
           <rect x="4" y="4" width="120" height="26" fill="url(#p)"/>
           <rect x="4" y="34" width="120" height="26" fill="url(#r)" opacity="0.6"/>"#,
        grad("p", "pad"),
        grad("r", "reflect")
    );
    assert_matches_svg(
        "linear_gradient",
        &img,
        &body,
        Region::around(4.0, 4.0, 124.0, 60.0, 1),
    );
}

#[test]
fn radial_stop_opacity() {
    let mut b = SceneBuilder::new(100, 90);
    b.fill(
        Shape::Rect {
            x: 5.0,
            y: 5.0,
            w: 90.0,
            h: 80.0,
            rx: 0.0,
        },
        Paint::Radial {
            cx: 50.0,
            cy: 45.0,
            r: 35.0,
            fx: 42.0,
            fy: 38.0,
            spread: Spread::Pad,
            transform: None,
            stops: vec![
                stop(0.0, hex(0xffeeaa, 1.0)),
                stop(0.35, hex(0xff8800, 0.6)),
                stop(0.8, hex(0x8800ff, 0.25)),
                stop(1.0, hex(0x220044, 0.0)),
            ],
        },
        DrawOpts::default(),
    );
    let img = exact(b);
    assert_matches_svg(
        "radial_stop_opacity",
        &img,
        r##"<defs><radialGradient id="g" gradientUnits="userSpaceOnUse" cx="50" cy="45" r="35" fx="42" fy="38">
              <stop offset="0" stop-color="#ffeeaa"/>
              <stop offset="0.35" stop-color="#ff8800" stop-opacity="0.6"/>
              <stop offset="0.8" stop-color="#8800ff" stop-opacity="0.25"/>
              <stop offset="1" stop-color="#220044" stop-opacity="0"/>
            </radialGradient></defs>
            <rect x="5" y="5" width="90" height="80" fill="url(#g)"/>"##,
        Region::around(5.0, 5.0, 95.0, 85.0, 1),
    );
}

/// Nebula's blob: an objectBoundingBox radial gradient on a rotated ellipse with rx != ry. The
/// writer resolves box units into the gradient transform `[bw, 0, 0, bh, bx, by]`.
#[test]
fn rotated_elliptical_radial_box_units() {
    let (cx, cy, rx, ry, deg) = (64.0, 48.0, 50.0, 22.0, 32.0);
    let white = |a: f32| [1.0, 1.0, 1.0, a];
    let mut b = SceneBuilder::new(128, 96);
    b.fill(
        Shape::Ellipse { cx, cy, rx, ry },
        Paint::Radial {
            cx: 0.5,
            cy: 0.5,
            r: 0.5,
            fx: 0.5,
            fy: 0.5,
            spread: Spread::Pad,
            transform: Some([2.0 * rx, 0.0, 0.0, 2.0 * ry, cx - rx, cy - ry]),
            stops: vec![
                stop(0.0, white(1.0)),
                stop(0.3, white(0.75)),
                stop(0.65, white(0.3)),
                stop(1.0, white(0.0)),
            ],
        },
        opts(0.9, Some(rotate(deg, cx, cy))),
    );
    let img = exact(b);
    assert_matches_svg(
        "rotated_elliptical_radial_box_units",
        &img,
        r##"<defs><radialGradient id="blob">
              <stop offset="0" stop-color="#fff" stop-opacity="1"/>
              <stop offset="0.3" stop-color="#fff" stop-opacity="0.75"/>
              <stop offset="0.65" stop-color="#fff" stop-opacity="0.3"/>
              <stop offset="1" stop-color="#fff" stop-opacity="0"/>
            </radialGradient></defs>
            <ellipse cx="64" cy="48" rx="50" ry="22" fill="url(#blob)" opacity="0.9"
                     transform="rotate(32 64 48)"/>"##,
        Region::around(14.0, 14.0, 114.0, 82.0, 1),
    );
}

#[test]
fn transform_rotates() {
    let mut b = SceneBuilder::new(112, 96);
    b.fill(
        Shape::Rect {
            x: 0.0,
            y: 0.0,
            w: 40.0,
            h: 20.0,
            rx: 3.0,
        },
        Paint::Solid(hex(0x2299dd, 1.0)),
        opts(1.0, Some([1.2, 0.7, -0.5, 0.9, 40.0, 8.0])),
    );
    b.stroke(
        Shape::Ellipse {
            cx: 0.0,
            cy: 0.0,
            rx: 14.0,
            ry: 8.0,
        },
        Paint::Solid(hex(0xdd4411, 1.0)),
        StrokeStyle {
            width: 3.0,
            ..StrokeStyle::default()
        },
        opts(0.8, Some(rotate(-25.0, 0.0, 0.0).map(|v| v * 1.5))),
    );
    let img = exact(b);
    // The stroked ellipse sits at the origin, so only a quarter of it is inside the canvas. The
    // SVG uses `stroke-opacity`, which for one shape equals `opacity`: resvg draws an element with
    // `opacity` into its own layer that extends past the canvas, and its antialiasing where the
    // stroke crosses the canvas edge then differs from a direct draw by up to ~50 levels.
    assert_matches_svg(
        "transform_rotates",
        &img,
        r##"<rect width="40" height="20" rx="3" fill="#2299dd" transform="matrix(1.2 0.7 -0.5 0.9 40 8)"/>
            <ellipse rx="14" ry="8" fill="none" stroke="#dd4411" stroke-width="3" stroke-opacity="0.8"
                     transform="scale(1.5) rotate(-25)"/>"##,
        Region::all(112, 96),
    );
}

/// Every degenerate shape or paint draws nothing and nothing panics.
#[test]
fn degenerate_shapes_draw_nothing() {
    let red = Paint::Solid(hex(0xff0000, 1.0));
    let rect = |w: f32, h: f32| Shape::Rect {
        x: 10.0,
        y: 10.0,
        w,
        h,
        rx: 2.0,
    };
    let ellipse = |rx: f32, ry: f32| Shape::Ellipse {
        cx: 20.0,
        cy: 20.0,
        rx,
        ry,
    };
    let path = |segments: Vec<Segment>| Shape::Path {
        fill_rule: FillRule::NonZero,
        segments,
    };
    let stroke = |width: f32| StrokeStyle {
        width,
        ..StrokeStyle::default()
    };
    let shapes = [
        rect(0.0, 10.0),
        rect(10.0, 0.0),
        rect(-5.0, 10.0),
        rect(10.0, -5.0),
        ellipse(0.0, 8.0),
        ellipse(8.0, 0.0),
        ellipse(-3.0, 8.0),
        path(vec![]),
        path(vec![Segment::MoveTo(5.0, 5.0)]),
        path(vec![Segment::Close, Segment::Close]),
    ];

    let mut b = SceneBuilder::new(40, 40);
    for s in &shapes {
        b.fill(s.clone(), red.clone(), DrawOpts::default());
        b.stroke(s.clone(), red.clone(), stroke(2.0), DrawOpts::default());
    }
    // Lines and points have no area to fill.
    b.fill(
        path(vec![Segment::MoveTo(2.0, 2.0), Segment::LineTo(30.0, 2.0)]),
        red.clone(),
        DrawOpts::default(),
    );
    let square = rect(10.0, 10.0);
    // Zero or negative stroke width.
    b.stroke(
        square.clone(),
        red.clone(),
        stroke(0.0),
        DrawOpts::default(),
    );
    b.stroke(
        square.clone(),
        red.clone(),
        stroke(-1.0),
        DrawOpts::default(),
    );
    // Zero opacity, zero alpha.
    b.fill(square.clone(), red.clone(), opts(0.0, None));
    b.fill(
        square.clone(),
        Paint::Solid(hex(0xff0000, 0.0)),
        DrawOpts::default(),
    );
    b.fill(square.clone(), red.clone(), opts(-2.0, None));
    // A singular transform collapses the shape.
    b.fill(
        square.clone(),
        red.clone(),
        opts(1.0, Some([0.0, 0.0, 0.0, 0.0, 5.0, 5.0])),
    );
    b.fill(
        square.clone(),
        red.clone(),
        opts(1.0, Some([1.0, 2.0, 0.5, 1.0, 0.0, 0.0])),
    );
    // Gradients with no stops paint nothing.
    b.fill(
        square.clone(),
        Paint::Linear {
            x1: 0.0,
            y1: 0.0,
            x2: 10.0,
            y2: 0.0,
            spread: Spread::Pad,
            transform: None,
            stops: vec![],
        },
        DrawOpts::default(),
    );
    b.fill(
        square.clone(),
        Paint::Radial {
            cx: 15.0,
            cy: 15.0,
            r: 5.0,
            fx: 15.0,
            fy: 15.0,
            spread: Spread::Pad,
            transform: None,
            stops: vec![],
        },
        DrawOpts::default(),
    );
    // A non-invertible gradient transform paints nothing.
    b.fill(
        square.clone(),
        Paint::Linear {
            x1: 0.0,
            y1: 0.0,
            x2: 10.0,
            y2: 0.0,
            spread: Spread::Pad,
            transform: Some([0.0; 6]),
            stops: vec![stop(0.0, hex(0xff0000, 1.0)), stop(1.0, hex(0x00ff00, 1.0))],
        },
        DrawOpts::default(),
    );
    // Far outside the canvas, and absurdly large.
    b.fill(
        Shape::Rect {
            x: 1e7,
            y: 1e7,
            w: 50.0,
            h: 50.0,
            rx: 0.0,
        },
        red.clone(),
        DrawOpts::default(),
    );
    b.stroke(
        Shape::Ellipse {
            cx: 3e38,
            cy: -3e38,
            rx: 3e38,
            ry: 1.0,
        },
        red.clone(),
        StrokeStyle {
            width: 3e38,
            dash: vec![1e-30, 1e-30],
            ..StrokeStyle::default()
        },
        DrawOpts::default(),
    );
    let img = exact(b);
    assert!(
        img.rgba.iter().all(|&v| v == 0),
        "degenerate shapes drew something"
    );
}

/// Colours, opacities and stop offsets outside 0..1 are clamped, not rejected.
#[test]
fn colors_opacity_and_offsets_clamp() {
    let draw = |color: [f32; 4], opacity: f32, offset: f32| {
        let mut b = SceneBuilder::new(32, 32);
        b.fill(
            Shape::Rect {
                x: 2.0,
                y: 2.0,
                w: 12.0,
                h: 28.0,
                rx: 0.0,
            },
            Paint::Solid(color),
            opts(opacity, None),
        );
        b.fill(
            Shape::Rect {
                x: 16.0,
                y: 2.0,
                w: 14.0,
                h: 28.0,
                rx: 0.0,
            },
            Paint::Linear {
                x1: 16.0,
                y1: 0.0,
                x2: 30.0,
                y2: 0.0,
                spread: Spread::Pad,
                transform: None,
                stops: vec![
                    stop(offset, hex(0x0000ff, 1.0)),
                    stop(1.0 - offset, hex(0x00ff00, 1.0)),
                ],
            },
            DrawOpts::default(),
        );
        exact(b).rgba
    };
    assert_eq!(
        draw([2.0, -1.0, 0.5, 1.5], 3.0, -4.0),
        draw([1.0, 0.0, 0.5, 1.0], 1.0, 0.0)
    );
}

#[test]
fn quality_fast_draws_geometry_the_same() {
    let mut b = SceneBuilder::new(48, 48);
    b.fill(
        Shape::Ellipse {
            cx: 24.0,
            cy: 24.0,
            rx: 17.0,
            ry: 11.0,
        },
        Paint::Solid(hex(0x44cc88, 0.7)),
        DrawOpts::default(),
    );
    let bytes = b.finish();
    let fast = render(&bytes, Quality::Fast, &[]).unwrap();
    let exact = render(&bytes, Quality::Exact, &[]).unwrap();
    assert_eq!(fast.rgba, exact.rgba);
}

#[test]
fn decode_errors_pass_through() {
    match render(b"PGM2", Quality::Exact, &[]) {
        Err(Error::Decode(e)) => assert_eq!((e.offset, e.reason), (0, "magic")),
        other => panic!("expected a decode error, got {other:?}"),
    }
}

#[test]
fn external_slot_without_image_errors() {
    let mut b = SceneBuilder::new(16, 16);
    b.external(CmdRegion {
        x: 0.0,
        y: 0.0,
        w: 4.0,
        h: 4.0,
    });
    let bytes = b.finish();
    assert!(matches!(
        render(&bytes, Quality::Exact, &[]),
        Err(Error::External(0))
    ));
    // A supplied image is checked too: it must be bounds-sized.
    let short = [0u8; 4];
    let ext = External {
        rgba: &short,
        bounds: (0, 0, 4, 4),
    };
    assert!(matches!(
        render(&bytes, Quality::Exact, &[ext]),
        Err(Error::External(0))
    ));
}

/// Grain inside a group draws (Task 6 implemented it; it used to be an `Unsupported` error).
#[test]
fn grain_inside_group_draws() {
    let mut b = SceneBuilder::new(16, 16);
    b.group(GroupOpts::default(), None, |b| {
        b.grain(GrainOpts {
            source: NoiseSource {
                kind: NoiseKind::FractalNoise,
                base_frequency: [0.8, 0.8],
                octaves: 2,
                seed: 1,
                stitch: true,
            },
            matrix: [
                0.0, 0.0, 0.0, 0.0, 1.0, //
                0.0, 0.0, 0.0, 0.0, 1.0, //
                0.0, 0.0, 0.0, 0.0, 1.0, //
                0.0, 0.0, 0.0, 0.0, 1.0,
            ],
            tile_w: 16.0,
            tile_h: 16.0,
            color_space: ColorSpace::Linear,
            opacity: 0.5,
        });
    });
    let img = exact(b);
    assert!(
        img.rgba.chunks(4).all(|p| p[3] > 0),
        "grain covers the canvas"
    );
}

/// A focal point outside the circle: SVG 1.1 moves it onto the circle's edge; resvg (usvg) does
/// the same before rendering, so the picture must match resvg.
#[test]
fn radial_focal_outside_circle() {
    let mut b = SceneBuilder::new(100, 90);
    b.fill(
        Shape::Rect {
            x: 5.0,
            y: 5.0,
            w: 90.0,
            h: 80.0,
            rx: 0.0,
        },
        Paint::Radial {
            cx: 50.0,
            cy: 45.0,
            r: 20.0,
            fx: 85.0,
            fy: 60.0,
            spread: Spread::Pad,
            transform: None,
            stops: vec![
                stop(0.0, hex(0xffeeaa, 1.0)),
                stop(0.5, hex(0xff4400, 0.8)),
                stop(1.0, hex(0x2200aa, 1.0)),
            ],
        },
        DrawOpts::default(),
    );
    let img = exact(b);
    assert_matches_svg(
        "radial_focal_outside_circle",
        &img,
        r##"<defs><radialGradient id="g" gradientUnits="userSpaceOnUse" cx="50" cy="45" r="20" fx="85" fy="60">
              <stop offset="0" stop-color="#ffeeaa"/>
              <stop offset="0.5" stop-color="#ff4400" stop-opacity="0.8"/>
              <stop offset="1" stop-color="#2200aa"/>
            </radialGradient></defs>
            <rect x="5" y="5" width="90" height="80" fill="url(#g)"/>"##,
        Region::around(5.0, 5.0, 95.0, 85.0, 1),
    );
}
