//! A generated wallpaper shaped like Seedwall's nebula (blurred haze, a turbulence gas filter
//! of colour-matrix layers composited with the shape and blurred, a starfield of small circles,
//! and a grain pattern tile): it must convert with no warnings, use Pigment's noise layers and
//! grain ops, and meet the bar against resvg.

mod common;

use pigment_render::cmd::{self, Op};

#[path = "support/nebula.rs"]
mod support;

use support::nebula;

#[test]
fn nebula_like_scene_meets_the_bar_with_pigment_effects() {
    let svg = nebula(480, 270, 300);
    let c = pigment_svg::convert(&svg).expect("converts");
    assert!(c.warnings.is_empty(), "{:?}", c.warnings);
    let scene = cmd::decode(&c.commands).expect("a valid command buffer");
    let mut kinds = (0, 0, 0);
    fn walk(ops: &[Op], k: &mut (usize, usize, usize)) {
        for op in ops {
            match op {
                Op::NoiseLayers { opts, shape } => {
                    k.0 += 1;
                    assert_eq!(opts.sources.len(), 2);
                    assert_eq!(opts.layers.len(), 3);
                    walk(shape, k);
                }
                Op::Grain(_) => k.1 += 1,
                Op::Group { opts, children, .. } => {
                    if opts.blur > 0.0 {
                        k.2 += 1;
                    }
                    walk(children, k);
                }
                _ => {}
            }
        }
    }
    walk(&scene.ops, &mut kinds);
    assert_eq!(
        kinds,
        (1, 1, 1),
        "one noise layers op, one grain, one blurred group"
    );
    common::assert_parity(&svg);
}
