//! The tile op (SVG's `pattern` paint): against tiny-skia's Repeat pattern, which is what resvg
//! fills a shape with, and the op's rules.

use pigment_render::builder::SceneBuilder;
use pigment_render::cmd::{
    DrawOpts, GroupOpts, MAX_DEPTH, MAX_TILE_PIXELS, Op, Paint, Region, Shape, TileOpts, decode,
};
use pigment_render::rng::Rng;
use pigment_render::{Error, Quality, render, render_rows};
use tiny_skia as ts;

const QUALITIES: [Quality; 3] = [Quality::Exact, Quality::Fast, Quality::Turbo];

fn rect(b: &mut SceneBuilder, r: [f32; 4], c: [f32; 4]) {
    let [x, y, w, h] = r;
    b.fill(
        Shape::Rect {
            x,
            y,
            w,
            h,
            rx: 0.0,
        },
        Paint::Solid(c),
        DrawOpts::default(),
    );
}

/// The tile's content: whole-pixel rects, one of them translucent.
fn content(b: &mut SceneBuilder) {
    rect(b, [0.0, 0.0, 5.0, 4.0], [1.0, 0.5, 0.0, 1.0]);
    rect(b, [3.0, 2.0, 6.0, 5.0], [0.0, 0.25, 1.0, 0.5]);
}

fn scene(size: (u32, u32), t: TileOpts) -> Vec<u8> {
    let mut b = SceneBuilder::new(size.0, size.1);
    rect(
        &mut b,
        [0.0, 0.0, size.0 as f32, size.1 as f32],
        [0.1, 0.2, 0.3, 1.0],
    );
    b.tile(t, content);
    b.finish()
}

fn oracle(size: (u32, u32), t: &TileOpts, matrix: ts::Transform) -> Vec<u8> {
    let mut b = SceneBuilder::new(t.width, t.height);
    content(&mut b);
    let tile = render(&b.finish(), Quality::Exact, &[]).unwrap().rgba;
    let tile =
        ts::Pixmap::from_vec(tile, ts::IntSize::from_wh(t.width, t.height).unwrap()).unwrap();
    let mut b = SceneBuilder::new(size.0, size.1);
    rect(
        &mut b,
        [0.0, 0.0, size.0 as f32, size.1 as f32],
        [0.1, 0.2, 0.3, 1.0],
    );
    let under = render(&b.finish(), Quality::Exact, &[]).unwrap().rgba;
    let mut pm =
        ts::Pixmap::from_vec(under, ts::IntSize::from_wh(size.0, size.1).unwrap()).unwrap();
    let paint = ts::Paint {
        shader: ts::Pattern::new(
            tile.as_ref(),
            ts::SpreadMode::Repeat,
            ts::FilterQuality::Bicubic,
            t.opacity,
            matrix,
        ),
        ..Default::default()
    };
    let all = ts::Rect::from_xywh(0.0, 0.0, size.0 as f32, size.1 as f32).unwrap();
    pm.fill_rect(all, &paint, ts::Transform::identity(), None);
    pm.take()
}

/// `render` gives premultiplied or straight pixels as its docs say; both sides here are opaque,
/// so they compare as they are.
#[test]
fn matches_tiny_skias_repeat_pattern() {
    let mut rng = Rng::new(7.0);
    let mut r = |a: f32, b: f32| a + (b - a) * rng.next() as f32;
    let (mut nearest, mut bicubic) = (0, 0);
    for case in 0..60 {
        let size = (97, 61);
        let (x, y) = (r(-30.0, 30.0), r(-30.0, 30.0));
        let m = match case % 4 {
            0 => ts::Transform::from_translate(x.round(), y.round()),
            1 => ts::Transform::from_translate(x, y),
            2 => ts::Transform::from_row(r(0.5, 3.0), 0.0, 0.0, r(0.5, 3.0), x, y),
            _ => ts::Transform::from_rotate(r(0.0, 360.0)).post_translate(x, y),
        };
        let t = TileOpts {
            width: 9,
            height: 8,
            transform: [m.sx, m.ky, m.kx, m.sy, m.tx, m.ty],
            opacity: if case % 3 == 0 { 0.6 } else { 1.0 },
        };
        if case % 4 < 2 {
            nearest += 1;
        } else {
            bicubic += 1;
        }
        let want = oracle(size, &t, m);
        for q in QUALITIES {
            let got = render(&scene(size, t), q, &[]).unwrap().rgba;
            assert!(got == want, "case {case} {q:?}");
        }
    }
    assert_eq!((nearest, bicubic), (30, 30));
}

/// A strip's rows are the whole frame's, in a masked group too.
#[test]
fn strips_are_the_frames_rows() {
    let size = (120u32, 90u32);
    for (transform, masked) in [
        ([1.0, 0.0, 0.0, 1.0, 3.0, 5.0], true),
        ([1.0, 0.0, 0.0, 1.0, 3.3, 5.7], false),
        ([0.8, 0.6, -0.6, 0.8, 3.3, 5.7], true),
        ([0.8, 0.6, -0.6, 0.8, 3.3, 5.7], false),
    ] {
        let t = TileOpts {
            width: 9,
            height: 8,
            transform,
            opacity: 0.9,
        };
        let mut b = SceneBuilder::new(size.0, size.1);
        rect(&mut b, [0.0, 0.0, 120.0, 90.0], [0.1, 0.2, 0.3, 1.0]);
        if masked {
            let opts = GroupOpts {
                region: Some(Region {
                    x: 9.0,
                    y: 9.0,
                    w: 100.0,
                    h: 60.0,
                }),
                ..GroupOpts::default()
            };
            let mask = |b: &mut SceneBuilder| rect(b, [10.5, 10.5, 90.0, 50.0], [1.0; 4]);
            b.group(opts, Some(&mask), |b| b.tile(t, content));
        } else {
            b.tile(t, content);
        }
        let cmds = b.finish();
        for q in QUALITIES {
            let whole = render(&cmds, q, &[]).unwrap().rgba;
            for y0 in (0..size.1).step_by(15) {
                let part = render_rows(&cmds, q, &[], (y0, y0 + 15)).unwrap().rgba;
                let at = (y0 * size.0 * 4) as usize;
                assert!(
                    part[..] == whole[at..at + part.len()],
                    "{transform:?} {q:?} row {y0}"
                );
            }
        }
    }
}

fn plain(width: u32, height: u32) -> TileOpts {
    TileOpts {
        width,
        height,
        transform: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        opacity: 1.0,
    }
}

#[test]
fn decodes_to_what_was_built_and_sizes_the_builder() {
    let t = plain(7, 6);
    let mut b = SceneBuilder::new(40, 30);
    b.tile(t, |b| {
        assert_eq!((b.width(), b.height()), (7, 6));
        content(b);
    });
    assert_eq!((b.width(), b.height()), (40, 30));
    let bytes = b.finish();
    let s = decode(&bytes).unwrap();
    assert!(
        matches!(&s.ops[..], [Op::Tile { opts, children }] if *opts == t && children.len() == 2)
    );
    for n in 0..bytes.len() {
        assert!(decode(&bytes[..n]).is_err());
    }
}

#[test]
fn refuses_externals_and_huge_tiles() {
    let mut b = SceneBuilder::new(40, 30);
    b.tile(plain(8, 8), |b| {
        b.external(Region {
            x: 0.0,
            y: 0.0,
            w: 1.0,
            h: 1.0,
        });
    });
    assert!(matches!(
        render(&b.finish(), Quality::Fast, &[]),
        Err(Error::External(0))
    ));
    let mut b = SceneBuilder::new(40, 30);
    b.tile(plain(8192, MAX_TILE_PIXELS / 8192 + 1), content);
    assert!(matches!(
        render(&b.finish(), Quality::Fast, &[]),
        Err(Error::Invalid(_))
    ));
}

/// Tiles in tiles to the decoder's limit draw without exhausting the stack.
#[test]
fn nested_tiles_draw() {
    fn nest(b: &mut SceneBuilder, n: usize) {
        if n == 0 {
            content(b);
        } else {
            b.tile(plain(9, 8), |b| nest(b, n - 1));
        }
    }
    let mut b = SceneBuilder::new(40, 30);
    nest(&mut b, MAX_DEPTH);
    let cmds = b.finish();
    for q in QUALITIES {
        let img = render(&cmds, q, &[]).unwrap();
        assert_eq!(img.rgba[3], 255);
    }
}
