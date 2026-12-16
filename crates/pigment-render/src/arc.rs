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

/// A point, in f64 as kurbo computes it.
type Pt = (f64, f64);

/// The arc from `from` to `to` with radii `radii`, rotated by `x_rotation` radians, with SVG's
/// `large_arc` and `sweep` flags, as cubics within `tolerance`: calls `cubic(p1, p2, p)` per
/// segment. Returns false (calls nothing) when the arc is a straight line (SVG then draws a line).
///
/// Everything but the last step depends only on the half-difference `(from - to) / 2`, the radii,
/// the rotation, the flags and the tolerance: the trig, the centre's offset from the midpoint and
/// each segment's points relative to the centre. The last step adds the midpoint
/// `(from + to) / 2`, then the centre's offset, then each point. So that part is kept in a memo
/// ([`Memo`]) by the exact bits of its inputs and reused: the nebula's stars, at coordinates
/// with two decimals, repeat about two thirds of their arcs' relative parts (round 13).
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
    arc(
        from, to, radii, x_rotation, large_arc, sweep, tolerance, &mut cubic,
    )
}

/// [`to_cubics`], once for every caller.
#[allow(clippy::too_many_arguments)]
fn arc(
    from: (f64, f64),
    to: (f64, f64),
    radii: (f64, f64),
    x_rotation: f64,
    large_arc: bool,
    sweep: bool,
    tolerance: f64,
    cubic: &mut dyn FnMut(Pt, Pt, Pt),
) -> bool {
    // kurbo `SvgArc::is_straight_line`.
    if radii.0.abs() <= 1e-5 || radii.1.abs() <= 1e-5 || from == to {
        return false;
    }
    let hd = ((from.0 - to.0) * 0.5, (from.1 - to.1) * 0.5);
    let hs = ((from.0 + to.0) * 0.5, (from.1 + to.1) * 0.5);
    let key = [
        hd.0,
        hd.1,
        radii.0,
        radii.1,
        x_rotation,
        tolerance,
        f64::from(u8::from(large_arc) | u8::from(sweep) << 1),
    ]
    .map(f64::to_bits);
    // kurbo's points: the centre (the midpoint plus the offset) plus each relative point.
    let emit = |offset: (f64, f64), segs: &[[(f64, f64); 3]], cubic: &mut dyn FnMut(_, _, _)| {
        let center = (offset.0 + hs.0, offset.1 + hs.1);
        for &[p1, p2, p3] in segs {
            cubic(
                (center.0 + p1.0, center.1 + p1.1),
                (center.0 + p2.0, center.1 + p2.1),
                (center.0 + p3.0, center.1 + p3.1),
            );
        }
    };
    if let Some(e) = MEMO.with_borrow_mut(|m| m.get(&key)) {
        emit(e.offset, &e.segs[..usize::from(e.n)], cubic);
        return true;
    }
    let mut e = Entry {
        key,
        ..Entry::EMPTY
    };
    let mut kept = true;
    relative(
        hd,
        radii,
        x_rotation,
        large_arc,
        sweep,
        tolerance,
        &mut |offset, seg| {
            e.offset = offset;
            if kept && usize::from(e.n) < MEMO_SEGS {
                e.segs[usize::from(e.n)] = seg;
                e.n += 1;
                return;
            }
            // More segments than an entry holds: emit them as they come, and keep none.
            if kept {
                emit(offset, &e.segs[..usize::from(e.n)], cubic);
                kept = false;
            }
            emit(offset, &[seg], cubic);
        },
    );
    if kept {
        emit(e.offset, &e.segs[..usize::from(e.n)], cubic);
        MEMO.with_borrow_mut(|m| m.put(e));
    }
    true
}

/// The relative part of [`to_cubics`]: calls `seg(offset, [p1, p2, p3])` per segment, with the
/// centre's offset from the midpoint and the segment's points relative to the centre.
fn relative(
    hd: (f64, f64),
    radii: (f64, f64),
    x_rotation: f64,
    large_arc: bool,
    sweep: bool,
    tolerance: f64,
    seg: &mut dyn FnMut(Pt, [Pt; 3]),
) {
    // kurbo `Arc::from_svg_arc`.
    let mut rx = radii.0.abs();
    let mut ry = radii.1.abs();
    let xr = rem_turn(x_rotation);
    let (sin_phi, cos_phi) = sin_cos(xr);
    let (hd_x, hd_y) = hd;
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
    // kurbo's centre is `cos_phi * transformed_cx - sin_phi * transformed_cy + hs_x` (and so on
    // for y): this offset, then the midpoint.
    let offset = (
        cos_phi * transformed_cx - sin_phi * transformed_cy,
        sin_phi * transformed_cx + cos_phi * transformed_cy,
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
        seg(offset, [p1, p2, p3]);
    }
}

/// The cosine of the sweep past which kurbo splits an arc in two (at tolerance 0.1 and radii
/// under about 367): `n = ceil(3.999999 sweep / 2 pi)` is 2 from `2 pi / 3.999999` radians, a
/// hair over a quarter turn.
const COS_SPLIT: f64 = -3.926_991_797_796_183_4e-7;

/// How far [`quarter`]'s cosine of the sweep must be from [`COS_SPLIT`] to call the split:
/// both its cosine and kurbo's sweep are within about 1e-14 of the true value.
const SPLIT_MARGIN: f64 = 1e-12;

#[cfg(test)]
thread_local! {
    /// Quarters [`quarter`] made itself, and those it declined to [`to_cubics`].
    pub(crate) static FAST: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

/// [`to_cubics`] of an ellipse's quarter as usvg makes it (rotation 0, `large_arc` false,
/// `sweep` true, tolerance 0.1), each point rounded to f32: writes the cubics' points (`p1`,
/// `p2`, `p` per segment) to `out` and returns how many there are (those past `out`'s end are
/// counted, not written), exactly the f32 points `to_cubics` gives, rounded; `None` where
/// `to_cubics` returns false (a straight line).
///
/// For a circle (the stars) it makes kurbo's centre and the start and end on the unit circle
/// (kurbo's `from_svg_arc`, simplified for equal radii and rotation 0), then takes the angles'
/// sines and cosines from those vectors, with square roots in place of `atan2`, `sin_cos` and
/// `tan`, and no memo (round 22: about a third of a millisecond of the nebula's stars under
/// V8's baseline compiler, where the trig and the memo cost the most). Its points differ from
/// kurbo's by about 1e-14 times the radius, plus the last rounding of each sum (kurbo's own
/// trig is within an ulp or two, and so is each step here). A point is used only when every
/// value within `1e-9 + |v| 2^-44` of it (some hundred times that) rounds to the same f32, so
/// the f32 is kurbo's; and the split into two segments only when the sweep is clearly on one
/// side of it ([`SPLIT_MARGIN`]). Anything else (a straight line, an ellipse, radii past the
/// `powf` bound, a chord far from a quarter's, a sweep not near a quarter turn, a rounding too
/// close to call: about one quarter in a thousand of the stars') is [`to_cubics`]'.
///
/// Radii: any sign, as kurbo takes them (their absolute values); radii within 1e-5 of zero
/// make a straight line (`None`), as `to_cubics` says; non-finite radii are `to_cubics`'.
/// The stars always pass positive radii. Tested in `quarter_radii_of_any_sign`.
pub(crate) fn quarter(
    from: (f32, f32),
    to: (f32, f32),
    radii: (f32, f32),
    out: &mut [(f32, f32)],
) -> Option<usize> {
    let f = |p: (f32, f32)| (f64::from(p.0), f64::from(p.1));
    let (from, to, radii) = (f(from), f(to), f(radii));
    let n = quarter_fast(from, to, radii, out);
    #[cfg(test)]
    FAST.set(match n {
        0 => (FAST.get().0, FAST.get().1 + 1),
        _ => (FAST.get().0 + 1, FAST.get().1),
    });
    if n != 0 {
        return Some(n);
    }
    let mut n = 0;
    let curved = to_cubics(from, to, radii, 0.0, false, true, 0.1, |a, b, c| {
        for q in [a, b, c] {
            if let Some(slot) = out.get_mut(n) {
                *slot = (q.0 as f32, q.1 as f32);
            }
            n += 1;
        }
    });
    curved.then_some(n)
}

/// `v` in f32, and whether every value within `e` of it rounds to the same (rounding is
/// monotonic, so the two ends of that interval tell).
#[inline(always)]
fn sure_f32(v: f64, e: f64) -> (f32, bool) {
    let r = v as f32;
    (r, (v - e) as f32 == r && (v + e) as f32 == r)
}

/// [`quarter`]'s own points (3 or 6, into `out`), or 0 for [`to_cubics`]. Straight-line code
/// with no closures or calls but `sqrt`: V8's baseline compiler keeps it in registers.
#[inline(never)]
fn quarter_fast(from: Pt, to: Pt, radii: Pt, out: &mut [(f32, f32)]) -> usize {
    // kurbo `SvgArc::is_straight_line`: `to_cubics` says so. Finite inputs (from f32) keep
    // every value below finite.
    let finite = (from.0 + from.1 + to.0 + to.1) * 0.0 == 0.0;
    if !(finite && radii.0.is_finite())
        || radii.0.abs() <= 1e-5
        || radii.1.abs() <= 1e-5
        || from == to
        || out.len() < 6
    {
        return 0;
    }
    // A circle's quarter (the stars'); an ellipse's is `to_cubics`'.
    let r = radii.0.abs();
    if radii.1.abs() != r {
        return 0;
    }
    let (px, py) = ((from.0 - to.0) * 0.5, (from.1 - to.1) * 0.5);
    let hs = ((from.0 + to.0) * 0.5, (from.1 + to.1) * 0.5);
    // kurbo `Arc::from_svg_arc` for a circle and rotation 0 (`p` is the half-difference): `rf`
    // is `|p|^2 / r^2`, the centre `coe (p.y, -p.x)` from the midpoint with `coe = sqrt(1 / rf -
    // 1)`. Its values to within a few ulps, where `rf` is well away from 1 (a quarter's is
    // about a half; near 1 kurbo's `coe` is mostly rounding, and over 1 it scales the radii).
    let q = (r * r) / (px * px + py * py);
    let ir = 1.0 / r;
    let coe = (q - 1.0).sqrt();
    let (tcx, tcy) = (coe * py, -coe * px);
    // The start and end on the unit circle: kurbo's `atan2` angles' cosines and sines.
    let (c0, s0) = ((px - tcx) * ir, (py - tcy) * ir);
    let (c1, s1) = ((-px - tcx) * ir, (-py - tcy) * ir);
    // The sweep (kurbo's, taken into 0..2 pi): its cosine and sine.
    let (cos_t, sin_t) = (c0 * c1 + s0 * s1, c0 * s1 - s0 * c1);
    // `n_err` is 3.999999 (no `powf`) only for radii under about 367; `rf` between a quarter
    // and three quarters; the vectors on the unit circle; the sweep near a quarter turn
    // (between a sixth and five sixths of a half turn) and not too close to the split to call.
    // NaN fails each.
    let near = |v: f64| (v - 1.0).abs() <= 1e-13;
    if !(1.1163 * (r / 0.1) < 4095.0
        && (4.0 / 3.0..=4.0).contains(&q)
        && near(c0 * c0 + s0 * s0)
        && near(c1 * c1 + s1 * s1)
        && sin_t > 0.5
        && (cos_t - COS_SPLIT).abs() > SPLIT_MARGIN)
    {
        return 0;
    }
    let (rx, ry) = (r, r);
    // One segment, or two through the start turned by half the sweep (`ch`, `sh`).
    let two = cos_t < COS_SPLIT;
    let ch = ((1.0 + cos_t) * 0.5).sqrt();
    let sh = sin_t / (2.0 * ch);
    let (cos_s, sin_s) = if two { (ch, sh) } else { (cos_t, sin_t) };
    // `arm = 4/3 tan(step / 4)`: `tan(step / 2)`, then halved again.
    let t = sin_s / (1.0 + cos_s);
    let arm = (4.0 / 3.0) * (t / (1.0 + (1.0 + t * t).sqrt()));
    let (cx, cy) = (tcx + hs.0, tcy + hs.1);
    // The tolerance `1e-9 + |v| 2^-44` for every point (each within about `1.6 r` of the
    // centre).
    let e = 1e-9 + (cx.abs() + cy.abs() + 2.0 * r) * (1.0 / 17_592_186_044_416.0);
    let (mut ca, mut sa) = (c0, s0);
    let mut ok = true;
    let segs = if two { 2 } else { 1 };
    for k in 0..segs {
        let (cb, sb) = if k + 1 < segs {
            (c0 * ch - s0 * sh, s0 * ch + c0 * sh)
        } else {
            (c1, s1)
        };
        // kurbo's `p0 + arm a`, `p3 - arm b` and `p3`, `a` and `b` the tangents.
        let (x0, y0, x3, y3) = (rx * ca, ry * sa, rx * cb, ry * sb);
        let pts = [
            (x0 - arm * (rx * sa), y0 + arm * (ry * ca)),
            (x3 + arm * (rx * sb), y3 - arm * (ry * cb)),
            (x3, y3),
        ];
        for (j, (x, y)) in pts.into_iter().enumerate() {
            let ((fx, okx), (fy, oky)) = (sure_f32(cx + x, e), sure_f32(cy + y, e));
            ok &= okx & oky;
            out[3 * k + j] = (fx, fy);
        }
        (ca, sa) = (cb, sb);
    }
    if ok { 3 * segs } else { 0 }
}

/// Segments an [`Entry`] holds: a quarter arc makes one, or two when float rounding puts its
/// sweep a hair over a quarter turn.
const MEMO_SEGS: usize = 2;
/// [`Memo`]'s size: 2^11 entries (about 360 KB), in sets of two. Measured on the nebula's 7,088
/// star arcs in one frame, with nothing kept from earlier frames: 57% reused at 2^10, 66% at
/// 2^11, 69% at 2^12 (a direct-mapped table: 54%, 61%, 66%), of at most 71%.
const MEMO_BITS: u32 = 11;

/// One arc's relative part: the key (the bits of the half-difference, radii, rotation, tolerance
/// and flags), the centre's offset from the midpoint, and the segments relative to the centre.
#[derive(Clone, Copy)]
struct Entry {
    key: [u64; 7],
    offset: (f64, f64),
    n: u8,
    segs: [[(f64, f64); 3]; MEMO_SEGS],
}

impl Entry {
    /// An unused slot: no key has these flag bits (`to_cubics` stores 0 to 3 as an f64).
    const EMPTY: Entry = Entry {
        key: [u64::MAX; 7],
        offset: (0.0, 0.0),
        n: 0,
        segs: [[(0.0, 0.0); 3]; MEMO_SEGS],
    };
}

/// A table of arcs' relative parts in sets of two (the most recently used first), kept for the
/// thread's lifetime. An entry is used only when its key's bits equal the arc's, so a hit gives
/// exactly what [`relative`] computes (the same operations on the same bits); a full set drops
/// its older entry.
struct Memo {
    table: Vec<[Entry; 2]>,
    /// Entries reused (the tests check the memo is exercised).
    #[cfg(test)]
    hits: usize,
}

impl Memo {
    fn set(key: &[u64; 7]) -> usize {
        let h = key[0] ^ key[1].rotate_left(21) ^ key[2].rotate_left(42) ^ key[3].rotate_left(11);
        let h = h ^ key[4].rotate_left(32) ^ key[5].rotate_left(53) ^ key[6];
        (h.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> (65 - MEMO_BITS)) as usize
    }

    fn get(&mut self, key: &[u64; 7]) -> Option<Entry> {
        let set = self.table.get_mut(Self::set(key))?;
        if set[1].key == *key {
            set.swap(0, 1);
        }
        let e = (set[0].key == *key).then_some(set[0]);
        #[cfg(test)]
        {
            self.hits += usize::from(e.is_some());
        }
        e
    }

    fn put(&mut self, e: Entry) {
        if self.table.is_empty() {
            self.table = vec![[Entry::EMPTY; 2]; 1 << (MEMO_BITS - 1)];
        }
        let set = &mut self.table[Self::set(&e.key)];
        set[1] = set[0];
        set[0] = e;
    }
}

thread_local! {
    static MEMO: std::cell::RefCell<Memo> = const {
        std::cell::RefCell::new(Memo {
            table: Vec::new(),
            #[cfg(test)]
            hits: 0,
        })
    };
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

    /// Arcs whose relative parts repeat at other positions (as the memo reuses them) match the
    /// reference bit for bit, at two-decimal coordinates like Seedwall's and at exact shifts of
    /// one arc, with quarters made of one, two and more segments, and both flags.
    #[test]
    fn repeated_relative_parts_match_the_reference() {
        let mut rng = Rng::new(13.0);
        let two = |v: f64| f64::from(((v * 100.0).round() / 100.0) as f32);
        let mut cubics = 0;
        for i in 0..60_000 {
            // A star: centre and radius with two decimals, in f32 as the buffer holds them.
            let (cx, cy) = (two(rng.range(0.0, 1920.0)), two(rng.range(0.0, 1080.0)));
            let r = two(rng.range(0.4, [5.0, 40.0, 900.0][i % 3]));
            let mut last = ((cx + r) as f32, cy as f32);
            for (x, y) in [(cx, cy + r), (cx - r, cy), (cx, cy - r), (cx + r, cy)] {
                let (x, y) = (x as f32, y as f32);
                let (curved, c) = check(
                    (f64::from(last.0), f64::from(last.1)),
                    (f64::from(x), f64::from(y)),
                    (r, r),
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
            // One arc at many exact shifts: the same half-difference, other midpoints.
            if i % 100 == 0 {
                let (dx, dy) = (rng.range(-8.0, 8.0), rng.range(-8.0, 8.0));
                let rr = (rng.range(0.5, 6.0), rng.range(0.5, 6.0));
                let (large, sweep) = (i % 200 == 0, i % 300 == 0);
                for k in 0..64 {
                    let o = (f64::from(k) * 1024.0, f64::from(k % 7) * -512.0);
                    check((o.0 + dx, o.1), (o.0, o.1 + dy), rr, 0.0, large, sweep, 0.1);
                }
            }
        }
        assert!(cubics > 240_000, "{cubics}");
        let hits = super::MEMO.with_borrow(|m| m.hits);
        assert!(hits > 30_000, "{hits}");
    }

    /// [`super::quarter`]'s cubics as f32 bits, and its return value.
    fn quarter_bits(from: (f32, f32), to: (f32, f32), radii: (f32, f32)) -> (bool, Vec<[u32; 6]>) {
        let mut pts = [(0.0f32, 0.0f32); 256];
        let Some(n) = super::quarter(from, to, radii, &mut pts) else {
            return (false, Vec::new());
        };
        assert!(n % 3 == 0 && n <= pts.len(), "{n}");
        let out = pts[..n]
            .as_chunks::<3>()
            .0
            .iter()
            .map(|[a, b, c]| [a.0, a.1, b.0, b.1, c.0, c.1].map(f32::to_bits))
            .collect();
        (true, out)
    }

    /// `to_cubics` of the same quarter (rotation 0, the flags and tolerance an ellipse uses),
    /// each point rounded to f32 as a star's outline rounds it.
    fn quarter_want(from: (f32, f32), to: (f32, f32), radii: (f32, f32)) -> (bool, Vec<[u32; 6]>) {
        let f = |p: (f32, f32)| (f64::from(p.0), f64::from(p.1));
        let mut out = Vec::new();
        let r = super::to_cubics(
            f(from),
            f(to),
            f(radii),
            0.0,
            false,
            true,
            0.1,
            |a, b, c| out.push([a.0, a.1, b.0, b.1, c.0, c.1].map(|v| (v as f32).to_bits())),
        );
        (r, out)
    }

    /// One ellipse's four quarters chained as `turbo_raster::star` chains them (each from the
    /// last cubic's end in f32): `quarter` against `to_cubics` rounded to f32, bit for bit.
    /// Returns the cubics made.
    fn quarters_match(cx: f32, cy: f32, rx: f32, ry: f32) -> usize {
        let mut last = (cx + rx, cy);
        let mut n = 0;
        for to in [(cx, cy + ry), (cx - rx, cy), (cx, cy - ry), (cx + rx, cy)] {
            let got = quarter_bits(last, to, (rx, ry));
            let want = quarter_want(last, to, (rx, ry));
            assert_eq!(got, want, "{cx} {cy} {rx} {ry}: {last:?} to {to:?}");
            n += got.1.len();
            last = match got.1.last() {
                Some(c) if got.0 => (f32::from_bits(c[4]), f32::from_bits(c[5])),
                _ => to,
            };
        }
        n
    }

    /// `quarter` (no trig: the angles' sines and cosines from the centre's unit vectors) gives
    /// `to_cubics`' f32 points bit for bit: stars at two-decimal coordinates like Seedwall's
    /// (where float rounding splits a quarter in two), dots far from the origin, ellipses,
    /// radii up to and past the `powf` bound (where it takes `to_cubics`), tiny and degenerate
    /// radii and odd values. Nearly every star takes the fast path; the rest are declined to
    /// `to_cubics` (an f32 rounding too close to call, or a split too close to call).
    #[test]
    fn quarter_matches_to_cubics_in_f32() {
        let mut rng = Rng::new(22.0);
        let two = |v: f64| ((v * 100.0).round() / 100.0) as f32;
        let (mut cubics, mut stars) = (0, (0, 0));
        for i in 0..150_000 {
            super::FAST.set((0, 0));
            let (cx, cy, rx, ry) = match i % 6 {
                // Seedwall's stars and dust: 1080p to 4K, two decimals.
                0 | 1 => {
                    let r = two(rng.range(0.3, 12.0));
                    (
                        two(rng.range(0.0, 3840.0)),
                        two(rng.range(0.0, 2556.0)),
                        r,
                        r,
                    )
                }
                // Anywhere, any f32, ellipses.
                2 => {
                    let s = [1.0, 64.0, 8192.0, 1e6][(i / 6) % 4];
                    let r = (
                        rng.range(0.0, s / 8.0) as f32,
                        rng.range(0.0, s / 8.0) as f32,
                    );
                    let r = if i % 4 == 0 { (r.0, r.0) } else { r };
                    (rng.range(-s, s) as f32, rng.range(-s, s) as f32, r.0, r.1)
                }
                // Radii either side of the `powf` bound (about 366.8).
                3 => {
                    let r = (366.8 + rng.range(-2.0, 2.0)) as f32;
                    (
                        rng.range(-4000.0, 4000.0) as f32,
                        rng.range(-4000.0, 4000.0) as f32,
                        r,
                        r * 0.7,
                    )
                }
                // Tiny radii, at and near kurbo's straight-line bound.
                4 => {
                    let r = [1e-5f32, 1.1e-5, 1e-4, 0.01][(i / 6) % 4];
                    (
                        two(rng.range(0.0, 1920.0)),
                        two(rng.range(0.0, 1080.0)),
                        r,
                        r,
                    )
                }
                // Odd values: zeros, huge, infinite, NaN.
                _ => {
                    let odd = [
                        0.0f32,
                        -0.0,
                        1e-30,
                        3e9,
                        f32::INFINITY,
                        f32::NAN,
                        1.0,
                        500.0,
                    ];
                    let mut v = || odd[(rng.next() * odd.len() as f64) as usize];
                    (v(), v(), v(), v())
                }
            };
            cubics += quarters_match(cx, cy, rx, ry);
            if i % 6 < 2 {
                let (fast, slow) = super::FAST.get();
                stars = (stars.0 + fast, stars.1 + slow);
            }
        }
        assert!(cubics > 400_000, "{cubics}");
        // The stars make 200,000 quarters, all but about one in a thousand on the fast path.
        let (fast, slow) = stars;
        assert!(
            fast + slow == 200_000 && slow < 1_000,
            "{fast} fast, {slow} declined"
        );
    }

    /// The split point [`super::quarter`] compares against is the cosine of kurbo's: a quarter
    /// takes two segments past `2 pi / 3.999999` radians.
    /// [`quarter`] with negative, zero, tiny and non-finite radii: the same f32 points (or
    /// the same straight line) as `to_cubics`, never a panic.
    #[test]
    fn quarter_radii_of_any_sign() {
        type Pt32 = (f32, f32);
        let cases: [(Pt32, Pt32, Pt32); 10] = [
            ((10.0, 5.0), (5.0, 10.0), (-5.0, -5.0)),
            ((10.0, 5.0), (5.0, 10.0), (-5.0, 5.0)),
            ((10.0, 5.0), (5.0, 10.0), (5.0, -5.0)),
            ((10.0, 5.0), (5.0, 10.0), (-5.0, -7.0)),
            ((10.0, 5.0), (5.0, 10.0), (0.0, 0.0)),
            ((10.0, 5.0), (5.0, 10.0), (-0.0, 5.0)),
            ((10.0, 5.0), (5.0, 10.0), (1e-6, -1e-6)),
            ((10.0, 5.0), (5.0, 10.0), (f32::NAN, 5.0)),
            ((10.0, 5.0), (5.0, 10.0), (f32::INFINITY, f32::NEG_INFINITY)),
            ((0.01, 0.0), (0.0, 0.01), (-0.01, -0.01)),
        ];
        for (from, to, radii) in cases {
            let got = quarter_bits(from, to, radii);
            assert_eq!(
                got,
                quarter_want(from, to, radii),
                "{from:?} {to:?} {radii:?}"
            );
        }
    }

    #[test]
    fn quarter_split_cosine() {
        let want = (2.0 * std::f64::consts::PI / 3.999_999).cos();
        assert!((super::COS_SPLIT - want).abs() < 1e-15, "{want:e}");
    }

    /// Quarters at the split itself: arcs whose sweep is a hair either side of `2 pi /
    /// 3.999999` (an endpoint moved along the circle), and straight on it, match `to_cubics`.
    #[test]
    fn quarters_at_the_split_match() {
        let split = 2.0 * std::f64::consts::PI / 3.999_999;
        for k in -2000..2000 {
            let a = split + f64::from(k) * 1e-9;
            for r in [0.6f64, 3.0, 40.0] {
                let to = ((r * a.cos()) as f32, (r * a.sin()) as f32);
                let got = quarter_bits((r as f32, 0.0), to, (r as f32, r as f32));
                assert_eq!(
                    got,
                    quarter_want((r as f32, 0.0), to, (r as f32, r as f32)),
                    "{k} {r}"
                );
            }
        }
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
