//! SVG elliptical arcs as cubic Béziers, the way usvg makes them.
//!
//! usvg turns `<ellipse>`, `<circle>` and rounded `<rect>` corners into arcs and converts each
//! arc with kurbo (`SvgArc` → `Arc::from_svg_arc` → `Arc::to_cubic_beziers(0.1)`, in f64). This is
//! a port of exactly that code, with the same operations in the same order, so the control
//! points come out bit for bit the same: small curves far from the origin cover pixels
//! differently otherwise. Ported from kurbo 0.13.1 (`src/svg.rs`, `src/arc.rs`), MIT or
//! Apache-2.0; see `THIRD_PARTY.md`.

use std::f64::consts::{FRAC_PI_2, PI};

/// The arc from `from` to `to` with radii `radii`, rotated by `x_rotation` radians, with SVG's
/// `large_arc` and `sweep` flags, as cubics within `tolerance`: calls `cubic(p1, p2, p)` per
/// segment. Returns false (calls nothing) when the arc is a straight line (SVG then draws a line).
#[allow(clippy::too_many_arguments)]
pub(crate) fn to_cubics(
    from: (f64, f64),
    to: (f64, f64),
    radii: (f64, f64),
    x_rotation: f64,
    large_arc: bool,
    sweep: bool,
    tolerance: f64,
    mut cubic: impl FnMut((f64, f64), (f64, f64), (f64, f64)),
) -> bool {
    // kurbo `SvgArc::is_straight_line`.
    if radii.0.abs() <= 1e-5 || radii.1.abs() <= 1e-5 || from == to {
        return false;
    }

    // kurbo `Arc::from_svg_arc`.
    let mut rx = radii.0.abs();
    let mut ry = radii.1.abs();
    let xr = x_rotation % (2.0 * PI);
    let (sin_phi, cos_phi) = xr.sin_cos();
    let hd_x = (from.0 - to.0) * 0.5;
    let hd_y = (from.1 - to.1) * 0.5;
    let hs_x = (from.0 + to.0) * 0.5;
    let hs_y = (from.1 + to.1) * 0.5;
    let p = (
        cos_phi * hd_x + sin_phi * hd_y,
        -sin_phi * hd_x + cos_phi * hd_y,
    );
    let rf = p.0 * p.0 / (rx * rx) + p.1 * p.1 / (ry * ry);
    if rf > 1.0 {
        let scale = rf.sqrt();
        rx *= scale;
        ry *= scale;
    }
    let rxry = rx * ry;
    let rxpy = rx * p.1;
    let rypx = ry * p.0;
    let sum_of_sq = rxpy * rxpy + rypx * rypx;
    let sign_coe = if large_arc == sweep { -1.0 } else { 1.0 };
    let coe = sign_coe * ((rxry * rxry - sum_of_sq) / sum_of_sq).abs().sqrt();
    let transformed_cx = coe * rxpy / ry;
    let transformed_cy = -coe * rypx / rx;
    let center = (
        cos_phi * transformed_cx - sin_phi * transformed_cy + hs_x,
        sin_phi * transformed_cx + cos_phi * transformed_cy + hs_y,
    );
    let start_v = ((p.0 - transformed_cx) / rx, (p.1 - transformed_cy) / ry);
    let end_v = ((-p.0 - transformed_cx) / rx, (-p.1 - transformed_cy) / ry);
    let start_angle = start_v.1.atan2(start_v.0);
    let mut sweep_angle = (end_v.1.atan2(end_v.0) - start_angle) % (2.0 * PI);
    if sweep && sweep_angle < 0.0 {
        sweep_angle += 2.0 * PI;
    } else if !sweep && sweep_angle > 0.0 {
        sweep_angle -= 2.0 * PI;
    }
    let radii = (rx, ry);

    // kurbo `Arc::append_iter`.
    let sign = sweep_angle.signum();
    let scaled_err = radii.0.max(radii.1) / tolerance;
    let n_err = (1.1163 * scaled_err).powf(1.0 / 6.0).max(3.999_999);
    let n = (n_err * sweep_angle.abs() * (1.0 / (2.0 * PI))).ceil();
    let angle_step = sweep_angle / n;
    let n = n as usize;
    let arm_len = (4.0 / 3.0) * (0.25 * angle_step).abs().tan() * sign;
    let mut angle0 = start_angle;
    let mut p0 = sample_ellipse(radii, x_rotation, angle0);
    for _ in 0..n {
        let angle1 = angle0 + angle_step;
        let a = sample_ellipse(radii, x_rotation, angle0 + FRAC_PI_2);
        let p1 = (p0.0 + arm_len * a.0, p0.1 + arm_len * a.1);
        let p3 = sample_ellipse(radii, x_rotation, angle1);
        let b = sample_ellipse(radii, x_rotation, angle1 + FRAC_PI_2);
        let p2 = (p3.0 - arm_len * b.0, p3.1 - arm_len * b.1);
        angle0 = angle1;
        p0 = p3;
        cubic(
            (center.0 + p1.0, center.1 + p1.1),
            (center.0 + p2.0, center.1 + p2.1),
            (center.0 + p3.0, center.1 + p3.1),
        );
    }
    true
}

/// kurbo `sample_ellipse`: the point at `angle` on the ellipse with `radii`, rotated.
fn sample_ellipse(radii: (f64, f64), x_rotation: f64, angle: f64) -> (f64, f64) {
    let (angle_sin, angle_cos) = angle.sin_cos();
    let u = radii.0 * angle_cos;
    let v = radii.1 * angle_sin;
    rotate_pt((u, v), x_rotation)
}

/// kurbo `rotate_pt`.
fn rotate_pt(pt: (f64, f64), angle: f64) -> (f64, f64) {
    let (angle_sin, angle_cos) = angle.sin_cos();
    (
        pt.0 * angle_cos - pt.1 * angle_sin,
        pt.0 * angle_sin + pt.1 * angle_cos,
    )
}
