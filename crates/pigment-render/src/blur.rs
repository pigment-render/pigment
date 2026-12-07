//! Gaussian blur the way resvg approximates it. Single channel, f32, so one call per alpha mask
//! instead of four channels of RGBA.
//!
//! - sigma >= 2: five box passes per axis, sizes from resvg's `create_box_gauss`, transparent (zero)
//!   outside the buffer ([`box_radii`]).
//! - 0.05 <= sigma < 2: a cascade of first-order recursive (IIR) filters ([`iir`]), the method
//!   resvg uses for small deviations.
//! - sigma < 0.05: no blur (resvg ignores such tiny deviations).
//!
//! [`gaussian`] is the single entry point and picks the method.

const STEPS: usize = 5;

/// Box radii for a sigma, identical to resvg's `create_box_gauss`.
pub fn box_radii(sigma: f32) -> [usize; STEPS] {
    if sigma <= 0.0 {
        return [0; STEPS];
    }
    let n = STEPS as f32;
    let w_ideal = (12.0 * sigma * sigma / n).sqrt() + 1.0;
    let mut wl = w_ideal.floor() as i32;
    if wl % 2 == 0 {
        wl -= 1;
    }
    let wu = wl + 2;
    let wlf = wl as f32;
    let m_ideal =
        (12.0 * sigma * sigma - n * wlf * wlf - 4.0 * n * wlf - 3.0 * n) / (-4.0 * wlf - 4.0);
    let m = m_ideal.round() as usize;
    let mut out = [0; STEPS];
    for (i, o) in out.iter_mut().enumerate() {
        let size = if i < m { wl } else { wu };
        *o = ((size - 1) / 2) as usize;
    }
    out
}

fn horz(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize) {
    let inv = 1.0 / (2 * r + 1) as f32;
    for y in 0..h {
        let row = &src[y * w..(y + 1) * w];
        let out = &mut dst[y * w..(y + 1) * w];
        let mut acc = 0f32;
        for &v in row.iter().take(r.min(w)) {
            acc += v;
        }
        for x in 0..w {
            if x + r < w {
                acc += row[x + r];
            }
            out[x] = acc * inv;
            if x >= r {
                acc -= row[x - r];
            }
        }
    }
}

fn vert(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize, acc: &mut [f32]) {
    let inv = 1.0 / (2 * r + 1) as f32;
    acc.fill(0.0);
    for y in 0..r.min(h) {
        for (a, v) in acc.iter_mut().zip(&src[y * w..(y + 1) * w]) {
            *a += v;
        }
    }
    for y in 0..h {
        if y + r < h {
            let add = &src[(y + r) * w..(y + r + 1) * w];
            for (a, v) in acc.iter_mut().zip(add) {
                *a += v;
            }
        }
        for (o, a) in dst[y * w..(y + 1) * w].iter_mut().zip(acc.iter()) {
            *o = a * inv;
        }
        if y >= r {
            let sub = &src[(y - r) * w..(y - r + 1) * w];
            for (a, v) in acc.iter_mut().zip(sub) {
                *a -= v;
            }
        }
    }
}

/// Sigma at and above which the box approximation is used; below it, [`iir`]. Same as resvg.
pub const BOX_THRESHOLD: f32 = 2.0;

/// Sigmas below this are treated as no blur, as resvg does.
pub const MIN_SIGMA: f32 = 0.05;

/// Blurs `buf` (w x h) in place with the given sigma (in buffer pixels), choosing the box
/// approximation or the IIR cascade the way resvg does. `tmp` is scratch for the box passes.
pub fn gaussian(buf: &mut [f32], w: usize, h: usize, sigma: f32, tmp: &mut Vec<f32>) {
    if sigma >= BOX_THRESHOLD {
        box_blur(buf, w, h, sigma, tmp);
    } else if sigma >= MIN_SIGMA {
        iir(buf, w, h, sigma);
    }
}

/// The box approximation alone (five passes per axis), whatever the sigma.
pub fn box_blur(buf: &mut [f32], w: usize, h: usize, sigma: f32, tmp: &mut Vec<f32>) {
    let radii = box_radii(sigma);
    tmp.resize(w * h, 0.0);
    let mut acc = vec![0f32; w];
    for &r in &radii {
        if r == 0 {
            continue;
        }
        vert(buf, tmp, w, h, r, &mut acc);
        horz(tmp, buf, w, h, r);
    }
}

/// The box approximation's passes along one axis applied to a line of `n` ones with zeros past
/// its ends: how much of a constant survives at each position next to the buffer's edges (1 away
/// from them). A rectangle's blur is the product of its two axes' profiles.
pub fn box_profile(n: usize, sigma: f32) -> Vec<f32> {
    let mut a = vec![1f32; n];
    let mut b = vec![0f32; n];
    for &r in &box_radii(sigma) {
        if r == 0 {
            continue;
        }
        horz(&a, &mut b, n, 1, r);
        std::mem::swap(&mut a, &mut b);
    }
    a
}

/// [`box_blur`] on 8-bit values (0..=255 held in f32), rounding to whole numbers after every
/// pass, ties to even, as resvg's RGBA8 box blur does. Used where a layer must match resvg's
/// 8-bit filter pipeline.
/// `tmp` must hold `w * h` values and `acc` `w` (the caller allocates them, so it can account for
/// the memory).
pub fn box_blur_8bit(
    buf: &mut [f32],
    w: usize,
    h: usize,
    sigma: f32,
    tmp: &mut [f32],
    acc: &mut [f32],
) {
    let radii = box_radii(sigma);
    for &r in &radii {
        if r == 0 {
            continue;
        }
        vert(buf, tmp, w, h, r, acc);
        tmp.iter_mut().for_each(|v| *v = v.round_ties_even());
        horz(tmp, buf, w, h, r);
        buf.iter_mut().for_each(|v| *v = v.round_ties_even());
    }
}

// ---------------------------------------------------------------------------------------------
// IIR blur attribution.
//
// The recursive (IIR) Gaussian below follows resvg's `filter/iir_blur.rs`
// (https://github.com/linebender/resvg, Copyright 2020 the Resvg Authors, licensed Apache-2.0 OR
// MIT), which is in turn based on Pascal Getreuer's gaussianiir
// (http://www.getreuer.info/home/gaussianiir), an implementation of the method of Alvarez and
// Mazorra, "Signal and Image Restoration using Shock Filters and Anisotropic Diffusion,"
// SIAM J. on Numerical Analysis, vol. 31, no. 2, pp. 590-605, 1994. gaussianiir is distributed
// under the Simplified BSD License, reproduced here as it requires:
//
// Copyright (c) 2011, Pascal Getreuer
// All rights reserved.
//
// Redistribution and use in source and binary forms, with or without modification, are permitted
// provided that the following conditions are met:
//
// * Redistributions of source code must retain the above copyright notice, this list of
//   conditions and the following disclaimer.
// * Redistributions in binary form must reproduce the above copyright notice, this list of
//   conditions and the following disclaimer in the documentation and/or other materials provided
//   with the distribution.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR
// IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND
// FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR
// CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
// DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
// DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY,
// WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY
// WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
// ---------------------------------------------------------------------------------------------

/// Number of causal/anti-causal filter pairs per axis in [`iir`].
const IIR_STEPS: i32 = 4;

/// Recursive Gaussian approximation: per axis, `IIR_STEPS` passes of a first-order filter run
/// forwards then backwards (Alvarez and Mazorra's discretisation of the heat equation, the scheme
/// resvg uses for small deviations), then one gain correction. The recursion starts from zero at
/// each edge, with no boundary extension, which is what resvg does, so results agree with it.
/// Blurs `buf` (w x h) in place; a sigma <= 0 leaves it unchanged.
pub fn iir(buf: &mut [f32], w: usize, h: usize, sigma: f32) {
    if sigma <= 0.0 || w == 0 || h == 0 {
        return;
    }
    let buf = &mut buf[..w * h];
    // One heat-equation time step per pass: lambda = t / steps with t = sigma^2 / 2, and nu the
    // pole of the first-order filter that solves that implicit step.
    let sigma = sigma as f64;
    let lambda = sigma * sigma / (2.0 * IIR_STEPS as f64);
    let nu = (1.0 + 2.0 * lambda - (1.0 + 4.0 * lambda).sqrt()) / (2.0 * lambda);
    let gain = (nu / lambda).powi(IIR_STEPS);
    let (nu, gain) = (nu as f32, gain as f32);

    for row in buf.chunks_exact_mut(w) {
        for _ in 0..IIR_STEPS {
            for x in 1..w {
                row[x] += nu * row[x - 1];
            }
            for x in (1..w).rev() {
                row[x - 1] += nu * row[x];
            }
        }
    }
    // Columns are independent, so run each pass across whole rows at a time.
    for _ in 0..IIR_STEPS {
        for y in 1..h {
            let (done, rest) = buf.split_at_mut(y * w);
            let prev = &done[(y - 1) * w..];
            for (c, p) in rest[..w].iter_mut().zip(prev) {
                *c += nu * p;
            }
        }
        for y in (1..h).rev() {
            let (head, tail) = buf.split_at_mut(y * w);
            let above = &mut head[(y - 1) * w..];
            for (a, c) in above.iter_mut().zip(&tail[..w]) {
                *a += nu * c;
            }
        }
    }
    let gain = gain * gain;
    for v in buf.iter_mut() {
        *v *= gain;
    }
}

/// resvg's IIR blur for one channel, in its exact arithmetic: `buf` holds the channel as
/// `value / 255` in f64, rows are filtered (`IIR_STEPS` rightward then leftward passes each),
/// then columns, then one gain `(nu / lambda)^(2 * steps)` for both axes together. The caller
/// truncates `value * 255` back to 8 bits, as resvg does. A sigma below [`MIN_SIGMA`] leaves
/// `buf` unchanged.
pub fn iir_8bit(buf: &mut [f64], w: usize, h: usize, sigma: f32) {
    if sigma < MIN_SIGMA || w == 0 || h == 0 {
        return;
    }
    let buf = &mut buf[..w * h];
    let sigma = f64::from(sigma);
    let steps = IIR_STEPS as usize;
    let lambda = (sigma * sigma) / (2.0 * steps as f64);
    let dnu = (1.0 + 2.0 * lambda - (1.0 + 4.0 * lambda).sqrt()) / (2.0 * lambda);
    for row in buf.chunks_exact_mut(w) {
        for _ in 0..steps {
            for x in 1..w {
                row[x] += dnu * row[x - 1];
            }
            for x in (1..w).rev() {
                row[x - 1] += dnu * row[x];
            }
        }
    }
    for x in 0..w {
        for _ in 0..steps {
            for y in 1..h {
                buf[y * w + x] += dnu * buf[(y - 1) * w + x];
            }
            for y in (1..h).rev() {
                buf[(y - 1) * w + x] += dnu * buf[y * w + x];
            }
        }
    }
    let post_scale = ((dnu * dnu).sqrt() / (lambda * lambda).sqrt()).powi(2 * steps as i32);
    buf.iter_mut().for_each(|v| *v *= post_scale);
}
