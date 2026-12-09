//! SVG elliptical arcs as cubic Béziers, the way usvg makes them.
//!
//! usvg turns `<ellipse>`, `<circle>` and rounded `<rect>` corners into arcs and converts each
//! arc with kurbo (`SvgArc` → `Arc::from_svg_arc` → `Arc::to_cubic_beziers(0.1)`, in f64). This is
//! a port of exactly that code, with the same operations in the same order, so the control
//! points come out bit for bit the same: small curves far from the origin cover pixels
//! differently otherwise. Ported from kurbo 0.13.1 (`src/svg.rs`, `src/arc.rs`), MIT or
//! Apache-2.0; see `THIRD_PARTY.md`.
//!
//! Round 10 hoisted the work that does not depend on the arc's angles, keeping every value bit
//! for bit (`tests::reference` keeps the plain port to check against): the rotation's sine and
//! cosine once per arc instead of once per sampled point, with no libm call for the rotation 0
//! that every ellipse and rounded corner uses; no `%` (libm's `fmod`) on an angle already under a
//! turn; no `powf` when kurbo's clamp decides the result; and each segment reuses the previous
//! one's last tangent. What is left is what the angles need: 2 `atan2`, 1 `tan` and a `sin_cos`
//! per sampled point (5 for an ellipse's quarter arc, down from 11 and a `powf`).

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
    let xr = rem_turn(x_rotation);
    let (sin_phi, cos_phi) = sin_cos(xr);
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
    let mut sweep_angle = rem_turn(end_v.1.atan2(end_v.0) - start_angle);
    if sweep && sweep_angle < 0.0 {
        sweep_angle += 2.0 * PI;
    } else if !sweep && sweep_angle > 0.0 {
        sweep_angle -= 2.0 * PI;
    }
    let radii = (rx, ry);

    // kurbo `Arc::append_iter`.
    let sign = sweep_angle.signum();
    let scaled_err = radii.0.max(radii.1) / tolerance;
    let x = 1.1163 * scaled_err;
    // Below 4095 (or NaN) the sixth root is under 3.99983, so the clamp gives 3.999999 whatever
    // `powf` rounds to: the call only matters above (radius over about 367 at tolerance 0.1).
    let n_err = if x >= 4095.0 {
        x.powf(1.0 / 6.0).max(3.999_999)
    } else {
        3.999_999
    };
    let n = (n_err * sweep_angle.abs() * (1.0 / (2.0 * PI))).ceil();
    let angle_step = sweep_angle / n;
    let n = n as usize;
    let arm_len = (4.0 / 3.0) * (0.25 * angle_step).abs().tan() * sign;
    // `rotate_pt`'s sine and cosine: of `x_rotation` itself, not `xr` (as kurbo).
    let rot = if x_rotation.to_bits() == xr.to_bits() {
        (sin_phi, cos_phi)
    } else {
        sin_cos(x_rotation)
    };
    let mut angle0 = start_angle;
    let mut p0 = sample_ellipse(radii, rot, angle0);
    // The tangent at `angle0`: the last segment's `b` (the same angle, so the same bits).
    let mut a = sample_ellipse(radii, rot, angle0 + FRAC_PI_2);
    for _ in 0..n {
        let angle1 = angle0 + angle_step;
        let p1 = (p0.0 + arm_len * a.0, p0.1 + arm_len * a.1);
        let p3 = sample_ellipse(radii, rot, angle1);
        let b = sample_ellipse(radii, rot, angle1 + FRAC_PI_2);
        let p2 = (p3.0 - arm_len * b.0, p3.1 - arm_len * b.1);
        angle0 = angle1;
        p0 = p3;
        a = b;
        cubic(
            (center.0 + p1.0, center.1 + p1.1),
            (center.0 + p2.0, center.1 + p2.1),
            (center.0 + p3.0, center.1 + p3.1),
        );
    }
    true
}

/// kurbo `sample_ellipse`: the point at `angle` on the ellipse with `radii`, rotated by the angle
/// whose sine and cosine are `rot`.
fn sample_ellipse(radii: (f64, f64), rot: (f64, f64), angle: f64) -> (f64, f64) {
    let (angle_sin, angle_cos) = angle.sin_cos();
    let u = radii.0 * angle_cos;
    let v = radii.1 * angle_sin;
    rotate_pt((u, v), rot)
}

/// kurbo `rotate_pt`, given the angle's sine and cosine.
fn rotate_pt(pt: (f64, f64), (angle_sin, angle_cos): (f64, f64)) -> (f64, f64) {
    (
        pt.0 * angle_cos - pt.1 * angle_sin,
        pt.0 * angle_sin + pt.1 * angle_cos,
    )
}

/// `a.sin_cos()`, without the call at ±0 (sine ±0 and cosine 1 exactly, in any libm).
fn sin_cos(a: f64) -> (f64, f64) {
    if a == 0.0 { (a, 1.0) } else { a.sin_cos() }
}

/// `a % (2.0 * PI)`, without the call under a turn: `fmod` is exact, and returns `a` itself
/// when `|a|` is below the divisor.
fn rem_turn(a: f64) -> f64 {
    if a.abs() < 2.0 * PI { a } else { fmod_turn(a) }
}

/// `a % (2.0 * PI)` out of line. Inline, LLVM turns [`rem_turn`]'s branch into a select and calls
/// `fmod` on every arc (round 13: the libcall ran for each of the stars' 7,000 arcs).
#[cold]
#[inline(never)]
fn fmod_turn(a: f64) -> f64 {
    a % (2.0 * PI)
}

#[cfg(test)]
pub(crate) mod tests {
    use crate::rng::Rng;

    /// The kurbo port as it was before round 10 hoisted its constant work: the reference every
    /// change here must match bit for bit.
    pub(crate) mod reference {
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
    }

    type Cubic = [u64; 6];

    /// Every cubic `f` makes, as bits, and its return value.
    fn bits(
        f: impl FnOnce(&mut dyn FnMut((f64, f64), (f64, f64), (f64, f64))) -> bool,
    ) -> (bool, Vec<Cubic>) {
        let mut out = Vec::new();
        let r = f(&mut |a, b, c| out.push([a.0, a.1, b.0, b.1, c.0, c.1].map(f64::to_bits)));
        (r, out)
    }

    /// `super::to_cubics` and the reference agree bit for bit on these arguments.
    #[allow(clippy::too_many_arguments)]
    fn check(
        from: (f64, f64),
        to: (f64, f64),
        radii: (f64, f64),
        rot: f64,
        large: bool,
        sweep: bool,
        tol: f64,
    ) -> (bool, Vec<Cubic>) {
        let new = bits(|c| super::to_cubics(from, to, radii, rot, large, sweep, tol, c));
        let old = bits(|c| reference::to_cubics(from, to, radii, rot, large, sweep, tol, c));
        assert_eq!(
            new, old,
            "{from:?} {to:?} {radii:?} {rot} {large} {sweep} {tol}"
        );
        new
    }

    /// Odd values: zeros of both signs, subnormals, huge, infinite and NaN.
    const ODD: [f64; 10] = [
        0.0,
        -0.0,
        5e-324,
        1e-300,
        1e-6,
        1e300,
        f64::MAX,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
    ];

    fn value(rng: &mut Rng, scale: f64) -> f64 {
        match (rng.next() * 12.0) as u32 {
            0 => ODD[(rng.next() * ODD.len() as f64) as usize],
            1 => f64::from(rng.range(-scale, scale) as f32),
            2 => rng.range(-scale, scale).round(),
            _ => rng.range(-scale, scale),
        }
    }

    /// An ellipse's four quarter arcs, chained as `draw::ellipse` and `raster::Outline::ellipse`
    /// chain them (each arc starts at the last cubic's end, rounded to f32), match the reference
    /// bit for bit over many centres and radii, odd values included. The outline's device
    /// transform is applied after the arcs, so it cannot change them.
    #[test]
    fn ellipse_quarters_match_the_reference() {
        let mut rng = Rng::new(10.0);
        let mut cubics = 0;
        for i in 0..200_000 {
            let scale = [1.0, 64.0, 2000.0, 1e7][i % 4];
            let (cx, cy) = (value(&mut rng, scale) as f32, value(&mut rng, scale) as f32);
            let (rx, ry) = if i % 3 == 0 {
                let r = value(&mut rng, scale / 4.0).abs() as f32;
                (r, r)
            } else {
                (
                    value(&mut rng, scale / 4.0) as f32,
                    value(&mut rng, scale / 4.0) as f32,
                )
            };
            let mut last = (cx + rx, cy);
            for (x, y) in [(cx, cy + ry), (cx - rx, cy), (cx, cy - ry), (cx + rx, cy)] {
                let (curved, c) = check(
                    (f64::from(last.0), f64::from(last.1)),
                    (f64::from(x), f64::from(y)),
                    (f64::from(rx), f64::from(ry)),
                    0.0,
                    false,
                    true,
                    0.1,
                );
                cubics += c.len();
                last = match c.last() {
                    Some(c) if curved => (f64::from_bits(c[4]) as f32, f64::from_bits(c[5]) as f32),
                    _ => (x, y),
                };
            }
        }
        assert!(cubics > 400_000, "{cubics}");
    }

    /// `rem_turn` is `%` bit for bit: under, at and past a turn, both signs, and odd values.
    #[test]
    fn rem_turn_is_fmod() {
        let turn = 2.0 * std::f64::consts::PI;
        let mut rng = Rng::new(12.0);
        let mut xs: Vec<f64> = ODD.to_vec();
        for t in [turn, 2.0 * turn, 1e6 * turn] {
            for k in -3i64..=3 {
                let b = (t.to_bits() as i64 + k) as u64;
                xs.extend([f64::from_bits(b), -f64::from_bits(b)]);
            }
        }
        xs.extend((0..100_000).map(|i| value(&mut rng, [1.0, 7.0, 100.0, 1e9][i % 4])));
        for a in xs {
            let (got, want) = (super::rem_turn(a), a % turn);
            assert!(
                got.to_bits() == want.to_bits() || (got.is_nan() && want.is_nan()),
                "{a}: {got} against {want}"
            );
        }
    }

    /// Radii either side of where `powf` starts to matter (kurbo's error bound at 4095).
    #[test]
    fn radii_near_the_powf_bound_match_the_reference() {
        assert!(4095f64.powf(1.0 / 6.0) < 3.9999);
        let edge = 4095.0 * 0.1 / 1.1163;
        for k in -3000..3000 {
            let r = edge + f64::from(k) * 1e-4;
            for (to, sweep) in [((0.0, r), true), ((-r, 0.0), false), ((-r, 0.0), true)] {
                check((r, 0.0), to, (r, r), 0.0, false, sweep, 0.1);
                check((r, 0.0), to, (r, r * 0.5), 0.3, true, sweep, 0.1);
            }
        }
    }

    /// Any arc (rotations, both flags, other tolerances, radii too small to reach, odd values)
    /// matches the reference bit for bit.
    #[test]
    fn any_arc_matches_the_reference() {
        let mut rng = Rng::new(11.0);
        let mut curved = 0;
        for i in 0..200_000 {
            let scale = [1.0, 64.0, 2000.0, 1e7][i % 4];
            let mut v = || value(&mut rng, scale);
            let (from, to, radii) = ((v(), v()), (v(), v()), (v(), v()));
            let rot = match i % 5 {
                0 => 0.0,
                1 => -0.0,
                2 => value(&mut rng, 7.0),
                3 => value(&mut rng, 100.0),
                _ => value(&mut rng, 1e6),
            };
            let tol = [0.1, 0.1, 0.01, 1.0, 1e-9][i % 5];
            let (large, sweep) = (rng.next() < 0.5, rng.next() < 0.5);
            curved += usize::from(check(from, to, radii, rot, large, sweep, tol).0);
        }
        assert!(curved > 100_000, "{curved}");
    }
}
