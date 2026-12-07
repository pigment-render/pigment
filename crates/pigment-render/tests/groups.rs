//! Groups, masks, externals and limits, rendered through the public `render` and compared with
//! resvg rendering the equivalent hand-written SVG (see `common` for the fidelity bar).

mod common;

use std::time::Instant;

use common::{Region, assert_matches_svg, fidelity, pixel, resvg_render};
use pigment_render::builder::SceneBuilder;
use pigment_render::cmd::{
    ColorSpace, DrawOpts, GroupOpts, Matrix, Paint, Region as CmdRegion, Shape, StrokeStyle,
};
use pigment_render::{Error, External, Image, Quality, render};

/// `#rrggbb` as a straight-alpha colour with alpha `a`.
fn hex(rgb: u32, a: f32) -> [f32; 4] {
    let c = |s: u32| ((rgb >> s) & 0xff) as f32 / 255.0;
    [c(16), c(8), c(0), a]
}

fn solid(rgb: u32, a: f32) -> Paint {
    Paint::Solid(hex(rgb, a))
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> Shape {
    Shape::Rect {
        x,
        y,
        w,
        h,
        rx: 0.0,
    }
}

fn region(x: f32, y: f32, w: f32, h: f32) -> CmdRegion {
    CmdRegion { x, y, w, h }
}

fn exact(b: SceneBuilder) -> Image {
    render(&b.finish(), Quality::Exact, &[]).expect("renders")
}

fn opacity(o: f32) -> GroupOpts {
    GroupOpts {
        opacity: o,
        ..GroupOpts::default()
    }
}

/// SVG's `rotate(deg cx cy)`.
fn rotate(deg: f32, cx: f32, cy: f32) -> Matrix {
    let (s, c) = deg.to_radians().sin_cos();
    [c, s, -s, c, cx - c * cx + s * cy, cy - s * cx - c * cy]
}

/// A luminance mask over the whole canvas, as `GroupOpts.mask` is defined.
fn mask_def(id: &str, w: u32, h: u32, body: &str) -> String {
    format!(
        r#"<mask id="{id}" maskUnits="userSpaceOnUse" maskContentUnits="userSpaceOnUse" x="0" y="0" width="{w}" height="{h}">{body}</mask>"#
    )
}

#[test]
fn group_opacity_over_overlapping_children() {
    let mut b = SceneBuilder::new(80, 60);
    b.group(opacity(0.5), None, |b| {
        b.fill(
            rect(10.0, 10.0, 40.0, 30.0),
            solid(0x2255ee, 1.0),
            DrawOpts::default(),
        );
        b.fill(
            rect(30.0, 20.0, 40.0, 30.0),
            solid(0xee5522, 1.0),
            DrawOpts::default(),
        );
    });
    let img = exact(b);
    // Over the overlap the top child wins and the layer is faded once: alpha 0.5, not 0.75.
    let p = pixel(&img, 40, 30);
    assert!(p[3].abs_diff(128) <= 1, "overlap {p:?}");
    let q = pixel(&img, 15, 15);
    assert!(q[3].abs_diff(128) <= 1, "single {q:?}");
    let f = assert_matches_svg(
        "group_opacity_over_overlapping_children",
        &img,
        r##"<g opacity="0.5"><rect x="10" y="10" width="40" height="30" fill="#2255ee"/>
            <rect x="30" y="20" width="40" height="30" fill="#ee5522"/></g>"##,
        Region::all(80, 60),
    );
    assert_eq!(f.max_err, 0, "a layer composite should be byte exact: {f}");
}

/// resvg draws a group with opacity into a layer that holds the whole content, so content
/// crossing the canvas edge is not clipped while it is rasterised. Pigment must do the same.
#[test]
fn group_layer_edge_matches_resvg() {
    let mut b = SceneBuilder::new(112, 96);
    b.group(opacity(0.5), None, |b| {
        b.stroke(
            Shape::Ellipse {
                cx: 0.0,
                cy: 0.0,
                rx: 14.0,
                ry: 8.0,
            },
            solid(0xdd4411, 1.0),
            StrokeStyle {
                width: 3.0,
                ..StrokeStyle::default()
            },
            DrawOpts {
                opacity: 1.0,
                transform: Some(rotate(-25.0, 0.0, 0.0).map(|v| v * 1.5)),
            },
        );
        b.fill(
            Shape::Ellipse {
                cx: 100.0,
                cy: 90.0,
                rx: 30.0,
                ry: 12.0,
            },
            solid(0x22aa66, 1.0),
            DrawOpts {
                opacity: 1.0,
                transform: Some(rotate(30.0, 100.0, 90.0)),
            },
        );
    });
    let img = exact(b);
    let f = assert_matches_svg(
        "group_layer_edge_matches_resvg",
        &img,
        r##"<g opacity="0.5">
              <ellipse rx="14" ry="8" fill="none" stroke="#dd4411" stroke-width="3" transform="scale(1.5) rotate(-25)"/>
              <ellipse cx="100" cy="90" rx="30" ry="12" fill="#22aa66" transform="rotate(30 100 90)"/>
            </g>"##,
        Region::all(112, 96),
    );
    assert_eq!(f.max_err, 0, "edge pixels should match resvg exactly: {f}");
}

#[test]
fn nested_groups_with_transform() {
    let mut b = SceneBuilder::new(96, 80);
    b.fill(
        rect(0.0, 0.0, 96.0, 80.0),
        solid(0x101820, 1.0),
        DrawOpts::default(),
    );
    b.group(opacity(0.8), None, |b| {
        b.fill(
            rect(8.0, 8.0, 50.0, 40.0),
            solid(0x44aaee, 1.0),
            DrawOpts::default(),
        );
        b.group(
            GroupOpts {
                opacity: 0.6,
                transform: Some(rotate(20.0, 50.0, 40.0)),
                ..GroupOpts::default()
            },
            None,
            |b| {
                b.fill(
                    rect(30.0, 25.0, 45.0, 30.0),
                    solid(0xffcc33, 1.0),
                    DrawOpts::default(),
                );
                b.fill(
                    Shape::Ellipse {
                        cx: 60.0,
                        cy: 40.0,
                        rx: 15.0,
                        ry: 15.0,
                    },
                    solid(0xee3366, 0.7),
                    DrawOpts::default(),
                );
            },
        );
    });
    let img = exact(b);
    assert_matches_svg(
        "nested_groups_with_transform",
        &img,
        r##"<rect width="96" height="80" fill="#101820"/>
            <g opacity="0.8"><rect x="8" y="8" width="50" height="40" fill="#44aaee"/>
              <g opacity="0.6" transform="rotate(20 50 40)">
                <rect x="30" y="25" width="45" height="30" fill="#ffcc33"/>
                <circle cx="60" cy="40" r="15" fill="#ee3366" fill-opacity="0.7"/>
              </g></g>"##,
        Region::all(96, 80),
    );
}

/// A group with opacity 1 and nothing else draws its children straight onto the parent, like
/// resvg's non-isolated groups: translucent overlapping children blend as if there were no group.
#[test]
fn plain_group_draws_through() {
    let draw = |b: &mut SceneBuilder| {
        b.fill(
            rect(5.0, 5.0, 30.0, 30.0),
            solid(0x3366cc, 0.6),
            DrawOpts::default(),
        );
        b.fill(
            rect(20.0, 20.0, 30.0, 30.0),
            solid(0xcc6633, 0.6),
            DrawOpts::default(),
        );
    };
    let mut a = SceneBuilder::new(56, 56);
    draw(&mut a);
    let mut g = SceneBuilder::new(56, 56);
    g.group(GroupOpts::default(), None, |b| draw(b));
    assert_eq!(exact(a).rgba, exact(g).rgba);
}

/// Luminance times alpha: white shows, opaque black hides, translucent white half shows, grey
/// shows by its luminance.
#[test]
fn mask_luminance_times_alpha() {
    let (w, h) = (120, 60);
    let mut b = SceneBuilder::new(w, h);
    let mask = |b: &mut SceneBuilder| {
        b.fill(
            rect(0.0, 0.0, 120.0, 60.0),
            solid(0xffffff, 1.0),
            DrawOpts::default(),
        );
        b.fill(
            rect(10.0, 10.0, 20.0, 40.0),
            solid(0x000000, 1.0),
            DrawOpts::default(),
        );
        b.fill(
            rect(40.0, 10.0, 20.0, 40.0),
            solid(0x000000, 0.5),
            DrawOpts::default(),
        );
        b.fill(
            rect(70.0, 10.0, 20.0, 40.0),
            solid(0x3388cc, 1.0),
            DrawOpts::default(),
        );
        b.fill(
            Shape::Ellipse {
                cx: 105.0,
                cy: 30.0,
                rx: 10.0,
                ry: 18.0,
            },
            solid(0x000000, 1.0),
            DrawOpts::default(),
        );
    };
    b.group(GroupOpts::default(), Some(&mask), |b| {
        b.fill(
            rect(0.0, 0.0, 120.0, 60.0),
            solid(0xe07020, 1.0),
            DrawOpts::default(),
        );
    });
    let img = exact(b);
    assert_eq!(pixel(&img, 20, 30)[3], 0, "opaque black hides");
    assert_eq!(pixel(&img, 35, 30)[3], 255, "white shows");
    let half = pixel(&img, 50, 30)[3];
    assert!(
        half.abs_diff(128) <= 1,
        "translucent black over white: {half}"
    );
    // Luminance of #3388cc: 0.2126 * 0.2 + 0.7152 * 0.533 + 0.0722 * 0.8 = 0.4821.
    let grey = pixel(&img, 80, 30)[3];
    assert!(grey.abs_diff(123) <= 1, "grey by luminance: {grey}");
    let body = format!(
        r##"<defs>{}</defs>
            <g mask="url(#m)"><rect width="120" height="60" fill="#e07020"/></g>"##,
        mask_def(
            "m",
            w,
            h,
            r##"<rect width="120" height="60" fill="#fff"/>
                <rect x="10" y="10" width="20" height="40" fill="#000"/>
                <rect x="40" y="10" width="20" height="40" fill="#000" fill-opacity="0.5"/>
                <rect x="70" y="10" width="20" height="40" fill="#3388cc"/>
                <ellipse cx="105" cy="30" rx="10" ry="18" fill="#000"/>"##
        )
    );
    let f = assert_matches_svg("mask_luminance_times_alpha", &img, &body, Region::all(w, h));
    assert_eq!(f.max_err, 0, "masks should match resvg exactly: {f}");
}

/// The mask is in the canvas's user space: the group's transform moves the children, not the
/// mask. An empty mask hides everything.
#[test]
fn mask_ignores_group_transform_and_empty_mask_hides() {
    let mut b = SceneBuilder::new(64, 48);
    let mask = |b: &mut SceneBuilder| {
        b.fill(
            rect(0.0, 0.0, 32.0, 48.0),
            solid(0xffffff, 1.0),
            DrawOpts::default(),
        );
    };
    b.group(
        GroupOpts {
            opacity: 0.75,
            transform: Some([1.0, 0.0, 0.0, 1.0, 10.0, 4.0]),
            ..GroupOpts::default()
        },
        Some(&mask),
        |b| {
            b.fill(
                rect(0.0, 0.0, 44.0, 30.0),
                solid(0x55cc99, 1.0),
                DrawOpts::default(),
            )
        },
    );
    let empty = |_: &mut SceneBuilder| {};
    b.group(GroupOpts::default(), Some(&empty), |b| {
        b.fill(
            rect(0.0, 36.0, 64.0, 12.0),
            solid(0xff0000, 1.0),
            DrawOpts::default(),
        );
    });
    let img = exact(b);
    let body = format!(
        r##"<defs>{}</defs>
            <g opacity="0.75" mask="url(#m)"><g transform="translate(10 4)"><rect width="44" height="30" fill="#55cc99"/></g></g>"##,
        mask_def(
            "m",
            64,
            48,
            r##"<rect width="32" height="48" fill="#fff"/>"##
        )
    );
    assert_matches_svg(
        "mask_ignores_group_transform",
        &img,
        &body,
        Region::all(64, 48),
    );
    assert_eq!(pixel(&img, 20, 20)[3], 191);
    assert_eq!(pixel(&img, 40, 20)[3], 0, "outside the mask");
    assert_eq!(pixel(&img, 20, 40), [0, 0, 0, 0], "empty mask hides");
}

/// Blur, then mask: the mask's edge stays sharp. Masking first and blurring after would soften
/// it, so the two orders give different pictures.
#[test]
fn mask_applied_after_blur() {
    let (w, h) = (96, 64);
    let blurred = GroupOpts {
        blur: 4.0,
        region: Some(region(0.0, 0.0, 96.0, 64.0)),
        ..GroupOpts::default()
    };
    let mask = |b: &mut SceneBuilder| {
        b.fill(
            rect(0.0, 0.0, 48.0, 64.0),
            solid(0xffffff, 1.0),
            DrawOpts::default(),
        );
    };
    let content = |b: &mut SceneBuilder| {
        b.fill(
            rect(20.0, 16.0, 56.0, 32.0),
            solid(0x3377ff, 1.0),
            DrawOpts::default(),
        );
    };

    let mut b = SceneBuilder::new(w, h);
    b.group(blurred, Some(&mask), content);
    let img = exact(b);

    let mut m = SceneBuilder::new(w, h);
    m.group(blurred, None, |b| {
        b.group(GroupOpts::default(), Some(&mask), content)
    });
    let mask_first = exact(m);
    let diff = fidelity(&img.rgba, &mask_first.rgba, w, Region::all(w, h));
    assert!(
        diff.max_err > 32,
        "blur then mask must differ from mask then blur: {diff}"
    );
    // The masked edge is sharp: just right of x = 48 nothing shows.
    assert_eq!(pixel(&img, 49, 32)[3], 0);
    assert!(pixel(&img, 47, 32)[3] > 200);
    assert!(
        pixel(&mask_first, 49, 32)[3] > 0,
        "mask first then blur bleeds past the edge"
    );

    let body = format!(
        r##"<defs>{}<filter id="b" filterUnits="userSpaceOnUse" x="0" y="0" width="96" height="64">
              <feGaussianBlur stdDeviation="4"/></filter></defs>
            <g filter="url(#b)" mask="url(#m)"><rect x="20" y="16" width="56" height="32" fill="#3377ff"/></g>"##,
        mask_def("m", w, h, r##"<rect width="48" height="64" fill="#fff"/>"##)
    );
    assert_matches_svg("mask_applied_after_blur", &img, &body, Region::all(w, h));
}

#[test]
fn blur_and_color_matrix_in_both_color_spaces() {
    let (w, h) = (80, 64);
    // Swap red and blue, halve alpha.
    let swap: [f32; 20] = [
        0.0, 0.0, 1.0, 0.0, 0.0, //
        0.0, 1.0, 0.0, 0.0, 0.0, //
        1.0, 0.0, 0.0, 0.0, 0.0, //
        0.0, 0.0, 0.0, 0.5, 0.0,
    ];
    for (space, css) in [
        (ColorSpace::Srgb, "sRGB"),
        (ColorSpace::Linear, "linearRGB"),
    ] {
        let mut b = SceneBuilder::new(w, h);
        b.fill(
            rect(0.0, 0.0, 80.0, 64.0),
            solid(0x203040, 1.0),
            DrawOpts::default(),
        );
        b.group(
            GroupOpts {
                blur: 3.0,
                color_matrix: Some(swap),
                color_space: space,
                region: Some(region(4.0, 4.0, 72.0, 56.0)),
                ..GroupOpts::default()
            },
            None,
            |b| {
                b.fill(
                    rect(16.0, 14.0, 30.0, 26.0),
                    solid(0xff8822, 1.0),
                    DrawOpts::default(),
                );
                b.fill(
                    Shape::Ellipse {
                        cx: 50.0,
                        cy: 38.0,
                        rx: 16.0,
                        ry: 12.0,
                    },
                    solid(0x22ddaa, 0.7),
                    DrawOpts::default(),
                );
            },
        );
        let img = exact(b);
        let m = swap.map(|v| v.to_string()).join(" ");
        let body = format!(
            r##"<defs><filter id="f" filterUnits="userSpaceOnUse" x="4" y="4" width="72" height="56" color-interpolation-filters="{css}">
                  <feColorMatrix type="matrix" values="{m}"/><feGaussianBlur stdDeviation="3"/></filter></defs>
                <rect width="80" height="64" fill="#203040"/>
                <g filter="url(#f)"><rect x="16" y="14" width="30" height="26" fill="#ff8822"/>
                  <ellipse cx="50" cy="38" rx="16" ry="12" fill="#22ddaa" fill-opacity="0.7"/></g>"##
        );
        assert_matches_svg(
            &format!("blur_and_color_matrix_{css}"),
            &img,
            &body,
            Region::all(w, h),
        );
    }
}

/// A transform together with blur or a colour matrix is rejected with `Error::Invalid` before
/// anything is drawn (the format can express it, so the decoder accepts it). A transform alone
/// is fine.
#[test]
fn transform_with_effects_rejected() {
    let t = Some([2.0, 0.0, 0.0, 2.0, 0.0, 0.0]);
    let cases = [
        GroupOpts {
            transform: t,
            blur: 2.0,
            ..GroupOpts::default()
        },
        GroupOpts {
            transform: t,
            color_matrix: Some([0.0; 20]),
            ..GroupOpts::default()
        },
    ];
    for opts in cases {
        let mut b = SceneBuilder::new(16, 16);
        b.group(opts, None, |_| {});
        assert!(
            matches!(
                render(&b.finish(), Quality::Exact, &[]),
                Err(Error::Invalid(_))
            ),
            "{opts:?}"
        );
    }
    let mut b = SceneBuilder::new(16, 16);
    b.group(
        GroupOpts {
            transform: t,
            ..GroupOpts::default()
        },
        None,
        |_| {},
    );
    assert!(render(&b.finish(), Quality::Exact, &[]).is_ok());
}

/// A premultiplied image composited source-over at its bounds, under the group's opacity.
#[test]
fn external_composites_in_bounds() {
    let (w, h) = (40u32, 30u32);
    let bounds = (6u32, 5u32, 10u32, 8u32);
    // Opaque green on the left half, half-transparent premultiplied white on the right.
    let mut ext = Vec::new();
    for _y in 0..bounds.3 {
        for x in 0..bounds.2 {
            ext.extend_from_slice(if x < 5 {
                &[0, 255, 0, 255]
            } else {
                &[128, 128, 128, 128]
            });
        }
    }
    let ext_region = region(6.0, 5.0, 10.0, 8.0);
    let mut b = SceneBuilder::new(w, h);
    b.fill(
        rect(0.0, 0.0, 40.0, 30.0),
        solid(0x0000ff, 1.0),
        DrawOpts::default(),
    );
    b.external(ext_region);
    b.group(opacity(0.5), None, |b| {
        b.fill(
            rect(20.0, 0.0, 20.0, 30.0),
            solid(0xff0000, 1.0),
            DrawOpts::default(),
        );
        b.external(region(24.0, 10.0, 10.0, 8.0));
    });
    let bytes = b.finish();
    let e = [
        External { rgba: &ext, bounds },
        External {
            rgba: &ext,
            bounds: (24, 10, 10, 8),
        },
    ];
    let img = render(&bytes, Quality::Exact, &e).expect("renders");
    assert_eq!(pixel(&img, 5, 5), [0, 0, 255, 255], "outside the bounds");
    assert_eq!(pixel(&img, 6, 5), [0, 255, 0, 255], "opaque external pixel");
    assert_eq!(
        pixel(&img, 15, 12),
        [128, 128, 255, 255],
        "translucent over blue"
    );
    assert_eq!(pixel(&img, 16, 12), [0, 0, 255, 255], "right of the bounds");
    assert_eq!(pixel(&img, 6, 13), [0, 0, 255, 255], "below the bounds");
    // Inside the 0.5 group: red then green over red, faded once, over blue.
    let p = pixel(&img, 24, 10);
    assert!(
        p[0].abs_diff(0) <= 1 && p[1].abs_diff(128) <= 1 && p[2].abs_diff(127) <= 1,
        "{p:?}"
    );
    let q = pixel(&img, 22, 10);
    assert!(
        q[0].abs_diff(128) <= 1 && q[1] == 0 && q[2].abs_diff(127) <= 1,
        "{q:?}"
    );
}

#[test]
fn missing_external_errors() {
    let mut b = SceneBuilder::new(32, 32);
    b.external(region(0.0, 0.0, 4.0, 4.0));
    // Inside an invisible group: still checked.
    b.group(opacity(0.0), None, |b| {
        b.external(region(8.0, 8.0, 2.0, 2.0));
    });
    let bytes = b.finish();
    let a = [0u8; 4 * 4 * 4];
    let small = [0u8; 2 * 2 * 4];
    let ok0 = External {
        rgba: &a,
        bounds: (0, 0, 4, 4),
    };
    let ok1 = External {
        rgba: &small,
        bounds: (8, 8, 2, 2),
    };
    assert!(render(&bytes, Quality::Exact, &[ok0, ok1]).is_ok());
    let expect = |e: &[External], slot: u32| match render(&bytes, Quality::Exact, e) {
        Err(Error::External(s)) => assert_eq!(s, slot),
        other => panic!("expected External({slot}), got {other:?}"),
    };
    expect(&[], 0);
    expect(&[ok0], 1);
    let wrong_len = External {
        rgba: &a[..60],
        bounds: (0, 0, 4, 4),
    };
    expect(&[wrong_len, ok1], 0);
    let moved = External {
        rgba: &small,
        bounds: (9, 8, 2, 2),
    };
    expect(&[ok0, moved], 1);
}

/// A group's region clips its layer (it is the filter region when the group has effects).
#[test]
fn group_region_clips() {
    let mut b = SceneBuilder::new(40, 40);
    b.group(
        GroupOpts {
            opacity: 0.5,
            region: Some(region(10.0, 10.0, 20.0, 20.0)),
            ..GroupOpts::default()
        },
        None,
        |b| {
            b.fill(
                rect(0.0, 0.0, 40.0, 40.0),
                solid(0xffffff, 1.0),
                DrawOpts::default(),
            )
        },
    );
    let img = exact(b);
    assert_eq!(pixel(&img, 9, 20)[3], 0);
    assert_eq!(pixel(&img, 10, 20)[3], 128);
    assert_eq!(pixel(&img, 29, 29)[3], 128);
    assert_eq!(pixel(&img, 30, 29)[3], 0);
}

fn big_scene(b: &mut SceneBuilder, w: f32, h: f32) {
    b.fill(
        rect(0.0, 0.0, w, h),
        solid(0x0b1020, 1.0),
        DrawOpts::default(),
    );
    b.fill(
        Shape::Ellipse {
            cx: w * 0.3,
            cy: h * 0.4,
            rx: w * 0.2,
            ry: h * 0.25,
        },
        Paint::Radial {
            cx: w * 0.3,
            cy: h * 0.4,
            r: w * 0.2,
            fx: w * 0.3,
            fy: h * 0.4,
            spread: Default::default(),
            transform: None,
            stops: vec![
                pigment_render::cmd::Stop {
                    offset: 0.0,
                    color: hex(0xffeeaa, 1.0),
                },
                pigment_render::cmd::Stop {
                    offset: 1.0,
                    color: hex(0x4422aa, 0.0),
                },
            ],
        },
        DrawOpts::default(),
    );
    b.group(opacity(0.5), None, |b| {
        b.fill(
            rect(w * 0.5, h * 0.2, w * 0.45, h * 0.6),
            solid(0x33aaff, 1.0),
            DrawOpts::default(),
        );
        b.fill(
            Shape::Ellipse {
                cx: w * 0.7,
                cy: h * 0.5,
                rx: w * 0.1,
                ry: h * 0.2,
            },
            solid(0xff5533, 1.0),
            DrawOpts::default(),
        );
    });
}

#[test]
fn renders_8k_native() {
    let (w, h) = (7680u32, 4320u32);
    let mut b = SceneBuilder::new(w, h);
    big_scene(&mut b, w as f32, h as f32);
    let t = Instant::now();
    let img = exact(b);
    println!("renders_8k_native: {:?}", t.elapsed());
    assert_eq!((img.width, img.height), (w, h));
    assert_eq!(img.rgba.len(), (w * h * 4) as usize);
    assert_eq!(pixel(&img, 1, 1), [0x0b, 0x10, 0x20, 255]);
    // Inside the 0.5 group's rect, away from the ellipse: half blue over the background.
    let p = pixel(&img, (w as f32 * 0.9) as u32, (h as f32 * 0.25) as u32);
    assert_eq!(p[3], 255);
    assert!(p[2].abs_diff(((0x20 + 0xff) / 2) as u8) <= 1, "{p:?}");
}

#[test]
fn rejects_over_cap() {
    for (w, h) in [(8193u32, 16u32), (16, 8193), (0, 16)] {
        let b = SceneBuilder::new(w, h);
        match render(&b.finish(), Quality::Exact, &[]) {
            Err(Error::Decode(e)) => assert_eq!(e.reason, "size", "{w}x{h}"),
            other => panic!("{w}x{h}: expected a size decode error, got {other:?}"),
        }
    }
    // The cap itself is accepted.
    let b = SceneBuilder::new(8192, 1);
    assert!(render(&b.finish(), Quality::Exact, &[]).is_ok());
}

/// A crop renders the same pixels as the same window of the full render: geometry (rects
/// crossing the window edge, curves inside it), gradients, a layer whose curve crosses the
/// window edge, and a mask. Direct draws of curves across the window edge are the one exception,
/// see `crop_direct_curve_across_window_edge`.
#[test]
fn crop_equals_window_of_full_render() {
    let (w, h) = (600u32, 400u32);
    let (vx, vy, cw, ch) = (133u32, 77u32, 300u32, 200u32);
    let scene = |b: &mut SceneBuilder| {
        b.fill(
            rect(0.0, 0.0, 600.0, 400.0),
            solid(0x102030, 1.0),
            DrawOpts::default(),
        );
        // Crosses the left and top window edges.
        b.fill(
            rect(100.0, 50.0, 120.0, 90.0),
            solid(0xff8844, 1.0),
            DrawOpts::default(),
        );
        // A curve crossing the bottom window edge, inside a layer.
        b.group(opacity(0.5), None, |b| {
            b.stroke(
                Shape::Ellipse {
                    cx: 250.0,
                    cy: 280.0,
                    rx: 70.0,
                    ry: 15.0,
                },
                solid(0x22ffee, 1.0),
                StrokeStyle {
                    width: 4.0,
                    ..StrokeStyle::default()
                },
                DrawOpts {
                    opacity: 1.0,
                    transform: Some(rotate(-10.0, 250.0, 280.0)),
                },
            );
        });
        // Wholly inside the window.
        b.fill(
            Shape::Ellipse {
                cx: 280.0,
                cy: 170.0,
                rx: 60.0,
                ry: 40.0,
            },
            Paint::Linear {
                x1: 220.0,
                y1: 130.0,
                x2: 340.0,
                y2: 210.0,
                spread: Default::default(),
                transform: None,
                stops: vec![
                    pigment_render::cmd::Stop {
                        offset: 0.0,
                        color: hex(0x22ccff, 1.0),
                    },
                    pigment_render::cmd::Stop {
                        offset: 1.0,
                        color: hex(0xcc22ff, 0.6),
                    },
                ],
            },
            DrawOpts {
                opacity: 1.0,
                transform: Some(rotate(15.0, 280.0, 170.0)),
            },
        );
        let mask = |b: &mut SceneBuilder| {
            b.fill(
                rect(0.0, 0.0, 600.0, 400.0),
                solid(0xffffff, 1.0),
                DrawOpts::default(),
            );
            b.fill(
                rect(330.0, 180.0, 40.0, 40.0),
                solid(0x000000, 1.0),
                DrawOpts::default(),
            );
        };
        b.group(opacity(0.6), Some(&mask), |b| {
            b.fill(
                rect(300.0, 150.0, 100.0, 80.0),
                solid(0x66ff99, 1.0),
                DrawOpts::default(),
            );
        });
    };
    let mut full = SceneBuilder::new(w, h);
    scene(&mut full);
    let full = exact(full);
    let mut crop = SceneBuilder::with_view(cw, ch, vx as f32, vy as f32);
    scene(&mut crop);
    let crop = exact(crop);
    let mut window = Vec::with_capacity((cw * ch * 4) as usize);
    for y in vy..vy + ch {
        let i = ((y * w + vx) * 4) as usize;
        window.extend_from_slice(&full.rgba[i..i + (cw * 4) as usize]);
    }
    assert!(
        crop.rgba == window,
        "crop differs: {}",
        fidelity(&crop.rgba, &window, cw, Region::all(cw, ch))
    );
}

/// tiny-skia rasterises a path that crosses the pixmap edge through its edge clipper, which
/// re-approximates the curve segments it cuts, so a curve drawn directly (not in a layer) across
/// the crop window's edge differs slightly from the full render along those segments. resvg does
/// the same: the crop matches resvg rendering the same SVG with the crop as its viewBox (to one level),
/// and differs from the window of the full render on a few edge pixels.
#[test]
fn crop_direct_curve_across_window_edge() {
    let (vx, vy, cw, ch) = (133u32, 77u32, 300u32, 200u32);
    let scene = |b: &mut SceneBuilder| {
        b.fill(
            Shape::Ellipse {
                cx: 430.0,
                cy: 200.0,
                rx: 30.0,
                ry: 50.0,
            },
            solid(0xddee22, 0.9),
            DrawOpts {
                opacity: 1.0,
                transform: Some(rotate(35.0, 430.0, 200.0)),
            },
        );
    };
    let mut full = SceneBuilder::new(600, 400);
    scene(&mut full);
    let full = exact(full);
    let mut crop = SceneBuilder::with_view(cw, ch, vx as f32, vy as f32);
    scene(&mut crop);
    let crop = exact(crop);

    let doc = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{cw}" height="{ch}" viewBox="{vx} {vy} {cw} {ch}">
            <ellipse cx="430" cy="200" rx="30" ry="50" fill="#ddee22" fill-opacity="0.9" transform="rotate(35 430 200)"/></svg>"##
    );
    let want = resvg_render(&doc, cw, ch);
    let f = fidelity(&crop.rgba, &want, cw, Region::all(cw, ch));
    println!("crop vs resvg crop: {f}");
    // One level off at most: resvg composes the viewBox offset with the rotation in a different
    // order, so the path's device coordinates differ in the last float bits.
    assert!(f.max_err <= 1, "the crop matches resvg's crop: {f}");

    let mut window = Vec::with_capacity((cw * ch * 4) as usize);
    for y in vy..vy + ch {
        let i = ((y * 600 + vx) * 4) as usize;
        window.extend_from_slice(&full.rgba[i..i + (cw * 4) as usize]);
    }
    let f = fidelity(&crop.rgba, &window, cw, Region::all(cw, ch));
    println!("crop vs window of full render: {f}");
    assert!(f.within2 > 0.999, "only a few edge pixels differ: {f}");
}

/// Colour channels above alpha (straight, not premultiplied, input) are clamped to alpha.
#[test]
fn external_not_premultiplied_is_clamped() {
    let mut b = SceneBuilder::new(4, 4);
    b.external(region(1.0, 1.0, 1.0, 1.0));
    let px = [255u8, 40, 0, 100];
    let img = render(
        &b.finish(),
        Quality::Exact,
        &[External {
            rgba: &px,
            bounds: (1, 1, 1, 1),
        }],
    )
    .expect("renders");
    assert_eq!(pixel(&img, 1, 1), [100, 40, 0, 100]);
    assert_eq!(pixel(&img, 0, 0), [0, 0, 0, 0]);
}

/// Swap red and blue: a pointwise effect with no reach.
const SWAP: [f32; 20] = [
    0.0, 0.0, 1.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, 0.0, //
    1.0, 0.0, 0.0, 0.0, 0.0, //
    0.0, 0.0, 0.0, 1.0, 0.0,
];

/// The stroked, rotated ellipse at the origin from Task 4's `transform_rotates`: it crosses the
/// canvas edge, so tiny-skia's edge clipper would change it if its layer stopped at the canvas.
fn edge_ellipse(b: &mut SceneBuilder) {
    b.stroke(
        Shape::Ellipse {
            cx: 0.0,
            cy: 0.0,
            rx: 14.0,
            ry: 8.0,
        },
        solid(0xdd4411, 1.0),
        StrokeStyle {
            width: 3.0,
            ..StrokeStyle::default()
        },
        DrawOpts {
            opacity: 1.0,
            transform: Some(rotate(-25.0, 0.0, 0.0).map(|v| v * 1.5)),
        },
    );
}

const EDGE_ELLIPSE_SVG: &str = r##"<ellipse rx="14" ry="8" fill="none" stroke="#dd4411" stroke-width="3" transform="scale(1.5) rotate(-25)"/>"##;

/// A colour matrix alone has no reach, but its layer must still hold content that crosses the
/// canvas edge, as resvg's filter layer (the region, fitted to -2W..3W) does.
#[test]
fn color_matrix_group_across_canvas_edge() {
    let (w, h) = (112, 96);
    let mut b = SceneBuilder::new(w, h);
    b.group(
        GroupOpts {
            color_matrix: Some(SWAP),
            color_space: ColorSpace::Linear,
            region: Some(region(-60.0, -60.0, 232.0, 216.0)),
            ..GroupOpts::default()
        },
        None,
        |b| {
            edge_ellipse(b);
            b.fill(
                rect(60.0, 40.0, 30.0, 30.0),
                solid(0x3366cc, 0.8),
                DrawOpts::default(),
            );
        },
    );
    let img = exact(b);
    let m = SWAP.map(|v| v.to_string()).join(" ");
    let body = format!(
        r##"<defs><filter id="f" filterUnits="userSpaceOnUse" x="-60" y="-60" width="232" height="216">
              <feColorMatrix type="matrix" values="{m}"/></filter></defs>
            <g filter="url(#f)">{EDGE_ELLIPSE_SVG}<rect x="60" y="40" width="30" height="30" fill="#3366cc" fill-opacity="0.8"/></g>"##
    );
    let f = assert_matches_svg(
        "color_matrix_group_across_canvas_edge",
        &img,
        &body,
        Region::all(w, h),
    );
    assert!(f.max_err <= 1, "{f}");
}

/// Small deviations use resvg's IIR blur; check them inside the canvas and across its edge, in
/// both colour spaces.
#[test]
fn small_sigma_group_blur() {
    let (w, h) = (96u32, 80u32);
    for sigma in [1.0f32, 1.5] {
        for (space, css) in [
            (ColorSpace::Srgb, "sRGB"),
            (ColorSpace::Linear, "linearRGB"),
        ] {
            for edge in [false, true] {
                let mut b = SceneBuilder::new(w, h);
                b.group(
                    GroupOpts {
                        blur: sigma,
                        color_matrix: Some(SWAP),
                        color_space: space,
                        region: Some(region(-20.0, -20.0, 136.0, 120.0)),
                        ..GroupOpts::default()
                    },
                    None,
                    |b| {
                        if edge {
                            edge_ellipse(b);
                        }
                        b.fill(
                            rect(40.0, 30.0, 30.0, 26.0),
                            solid(0x33cc66, 0.9),
                            DrawOpts::default(),
                        );
                        b.fill(
                            Shape::Ellipse {
                                cx: 60.0,
                                cy: 55.0,
                                rx: 14.0,
                                ry: 9.0,
                            },
                            solid(0xffaa22, 1.0),
                            DrawOpts::default(),
                        );
                    },
                );
                let img = exact(b);
                let m = SWAP.map(|v| v.to_string()).join(" ");
                let extra = if edge { EDGE_ELLIPSE_SVG } else { "" };
                let body = format!(
                    r##"<defs><filter id="f" filterUnits="userSpaceOnUse" x="-20" y="-20" width="136" height="120" color-interpolation-filters="{css}">
                          <feColorMatrix type="matrix" values="{m}"/><feGaussianBlur stdDeviation="{sigma}"/></filter></defs>
                        <g filter="url(#f)">{extra}<rect x="40" y="30" width="30" height="26" fill="#33cc66" fill-opacity="0.9"/>
                          <ellipse cx="60" cy="55" rx="14" ry="9" fill="#ffaa22"/></g>"##
                );
                let f = assert_matches_svg(
                    &format!("small_sigma_group_blur σ{sigma} {css} edge={edge}"),
                    &img,
                    &body,
                    Region::all(w, h),
                );
                // The IIR path copies resvg's arithmetic, so only last-bit float noise remains.
                assert!(f.max_err <= 1, "σ{sigma} {css} edge={edge}: {f}");
            }
        }
    }
}

/// An overscanned glow at 8K: resvg's layer for it would be about 3W x 3H (1.2 GB), past the
/// live-layer cap, so the layer falls back to the canvas plus a margin instead of failing.
#[test]
fn renders_8k_overscanned_group() {
    let (w, h) = (7680u32, 4320u32);
    let (wf, hf) = (w as f32, h as f32);
    let mut b = SceneBuilder::new(w, h);
    b.fill(
        rect(0.0, 0.0, wf, hf),
        solid(0x000000, 1.0),
        DrawOpts::default(),
    );
    b.group(opacity(0.6), None, |b| {
        b.fill(
            Shape::Ellipse {
                cx: wf / 2.0,
                cy: hf / 2.0,
                rx: wf * 1.5,
                ry: hf * 1.5,
            },
            solid(0xffffff, 1.0),
            DrawOpts::default(),
        );
    });
    let t = Instant::now();
    let img = exact(b);
    println!("renders_8k_overscanned_group: {:?}", t.elapsed());
    for (x, y) in [(0, 0), (w / 2, h / 2), (w - 1, h - 1)] {
        let p = pixel(&img, x, y);
        assert!(p[3] == 255 && p[0].abs_diff(153) <= 1, "({x}, {y}) {p:?}");
    }
}
