//! Task 11 round 6, part B: `Turbulence::row_sums` evaluates feTurbulence along a grid row as a
//! piecewise polynomial in x (four coefficients per lattice cell, per row and octave). It must be
//! the same function as the per-sample kernel `Turbulence::sum_at`: every sample within 1e-5.

use pigment_render::turb::{Axis, RowCache, Turbulence};

/// Sample positions as Fast's noise grid makes them: `n` cells of `step` device pixels from
/// `origin`, sampled half a pixel up and left of each cell centre, in user space (`scale`,
/// `offset`).
fn coords(origin: f64, step: f64, n: usize, scale: f64, offset: f64) -> Vec<f64> {
    (0..n)
        .map(|k| (origin + (k as f64 + 0.5) * step - 0.5 - offset) / scale)
        .collect()
}

/// The largest difference between `row_sums` and `sum_at` over every sample of the grid, for
/// the whole row and for a cut of it.
fn worst(
    t: &Turbulence,
    xs: &[f64],
    ys: &[f64],
    freq: (f64, f64),
    octaves: u32,
    fractal: bool,
) -> f32 {
    let xa: Vec<Axis> = t.axis(xs, freq.0, octaves, true);
    let ya: Vec<Axis> = t.axis(ys, freq.1, octaves, false);
    let mut out = vec![[f32::NAN; 4]; xs.len()];
    let mut worst = 0f32;
    let n = xs.len();
    for (j, _) in ys.iter().enumerate() {
        for range in [0..n, n / 3..n - n / 4] {
            out.fill([f32::NAN; 4]);
            if fractal {
                t.row_sums::<true>(&xa, &ya, j, range.clone(), &mut out);
            } else {
                t.row_sums::<false>(&xa, &ya, j, range.clone(), &mut out);
            }
            for (i, o) in out.iter().enumerate() {
                if !range.contains(&i) {
                    assert!(o[0].is_nan(), "sample {i} outside {range:?} written");
                }
            }
            for i in range {
                let want = if fractal {
                    t.sum_at::<true>(&xa, &ya, i, j)
                } else {
                    t.sum_at::<false>(&xa, &ya, i, j)
                };
                for k in 0..4 {
                    let d = (out[i][k] - want[k]).abs();
                    assert!(d.is_finite(), "sample {i}, {j} channel {k} not written");
                    worst = worst.max(d);
                }
            }
        }
    }
    worst
}

#[test]
fn row_sums_match_sum_at() {
    let mut overall = 0f32;
    for seed in [7, 1749, 8275] {
        let t = Turbulence::new(seed);
        for fractal in [true, false] {
            for octaves in 1..=4 {
                // Lattice cells from about 200 samples wide down to under one: base frequencies
                // times step 2 from 0.0025 (the nebula's gas is near 0.005) up to 0.6.
                for freq in [0.003086, 0.0061728, 0.012, 0.04, 0.17, 0.33, 0.6] {
                    for &(step, ox, oy, w, h, scale) in &[
                        (2.0, 0.0, 0.0, 61usize, 9usize, 1.0),
                        (2.0, -37.0, 413.0, 97, 5, 1.0),
                        (3.0, 1210.5, 17.25, 33, 7, 1.0),
                        (5.0, 3.0, -9.0, 17, 3, 1.5),
                        (1.0, 0.0, 0.0, 41, 4, 0.75),
                    ] {
                        let xs = coords(ox, step, w, scale, 0.0);
                        let ys = coords(oy, step, h, scale, 0.0);
                        let fy = freq * 1.37;
                        let d = worst(&t, &xs, &ys, (freq, fy), octaves, fractal);
                        assert!(
                            d < 1e-5,
                            "seed {seed}, fractal {fractal}, {octaves} octaves, freq {freq}, step {step}: {d}"
                        );
                        overall = overall.max(d);
                    }
                }
            }
        }
    }
    println!("largest difference from sum_at: {overall:e}");
}

/// `row_lanes` (samples along the SIMD lanes, one channel at a time, only the channels asked
/// for) is `row_sums` to the bit on every sample of the range, for every subset of channels, and
/// leaves every other sample of its rows alone.
#[test]
fn row_lanes_match_row_sums_bit_for_bit() {
    let subsets: [&[usize]; 6] = [&[0, 1, 2, 3], &[0, 1, 3], &[2, 3], &[3], &[1], &[0, 2]];
    for seed in [7, 1749, 8275] {
        let t = Turbulence::new(seed);
        for fractal in [true, false] {
            for octaves in 1..=4 {
                for freq in [0.003086, 0.0061728, 0.012, 0.04, 0.17, 0.33, 0.6] {
                    for &(step, ox, oy, w, h, scale) in &[
                        (2.0, 0.0, 0.0, 61usize, 9usize, 1.0),
                        (2.0, -37.0, 413.0, 97, 5, 1.0),
                        (3.0, 1210.5, 17.25, 33, 7, 1.0),
                        (5.0, 3.0, -9.0, 17, 3, 1.5),
                        (1.0, 0.0, 0.0, 41, 4, 0.75),
                        (2.0, 5.0, 5.0, 3, 2, 1.0),
                    ] {
                        let xs = coords(ox, step, w, scale, 0.0);
                        let ys = coords(oy, step, h, scale, 0.0);
                        let xa: Vec<Axis> = t.axis(&xs, freq, octaves, true);
                        let ya: Vec<Axis> = t.axis(&ys, freq * 1.37, octaves, false);
                        let n = xs.len();
                        let mut want = vec![[f32::NAN; 4]; n];
                        let mut caches: Vec<RowCache> =
                            subsets.iter().map(|_| RowCache::default()).collect();
                        let mut got: [Vec<f32>; 4] =
                            std::array::from_fn(|_| vec![f32::NAN; n.next_multiple_of(4)]);
                        for j in 0..ys.len() {
                            for range in [0..n, n / 3..n - n / 4, 1..n, n - 1..n] {
                                if fractal {
                                    t.row_sums::<true>(&xa, &ya, j, range.clone(), &mut want);
                                } else {
                                    t.row_sums::<false>(&xa, &ya, j, range.clone(), &mut want);
                                }
                                for (chans, cache) in subsets.iter().zip(caches.iter_mut()) {
                                    for g in got.iter_mut() {
                                        g.fill(f32::NAN);
                                    }
                                    if fractal {
                                        t.row_lanes::<true>(
                                            &xa,
                                            &ya,
                                            j,
                                            range.clone(),
                                            chans,
                                            &mut got,
                                            cache,
                                        );
                                    } else {
                                        t.row_lanes::<false>(
                                            &xa,
                                            &ya,
                                            j,
                                            range.clone(),
                                            chans,
                                            &mut got,
                                            cache,
                                        );
                                    }
                                    for (c, g) in got.iter().enumerate() {
                                        for (i, v) in g.iter().enumerate() {
                                            if range.contains(&i) && chans.contains(&c) {
                                                assert_eq!(
                                                    v.to_bits(),
                                                    want[i][c].to_bits(),
                                                    "seed {seed}, fractal {fractal}, {octaves} octaves, freq {freq}, step {step}, row {j}, {range:?}, sample {i}, channel {c}"
                                                );
                                            } else {
                                                assert!(
                                                    v.is_nan(),
                                                    "sample {i} channel {c} written"
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
