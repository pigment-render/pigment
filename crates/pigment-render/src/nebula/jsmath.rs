//! The JavaScript maths the nebula generator calls, with V8's results bit for bit.
//!
//! Seedwall's generator runs in V8; its numbers reach the command buffer (most rounded to 2
//! decimals, the blob rotations written in full as f32), so each function here is V8's algorithm,
//! not Rust's or the platform's libm:
//!
//! - `round`: ECMAScript `Math.round` (ties towards +infinity, -0 kept).
//! - `sin`, `cos`: fdlibm's `__kernel_sin`/`__kernel_cos` and `__ieee754_rem_pio2`, as V8's
//!   `base::ieee754` ports them. Node's V8 is built without `V8_USE_LIBM_TRIG_FUNCTIONS`, so it is fdlibm (checked: see below).
//! - `pow`: fdlibm's `__ieee754_pow` as V8 ports it (`base::ieee754::pow`), with V8's grouping of
//!   one line (`r = z t1 / ((t1 - 2) - (w + z w))`; fdlibm divides first).
//! - `hypot`: V8's `MathHypot` builtin (math.tq): scale by the largest, Kahan sum, sqrt, rescale.
//!
//! V8 compiles these C++ functions with the platform's compiler, and clang contracts `a * b + c`
//! into one fused multiply-add where the target has one. x86-64 builds (V8's baseline has no FMA:
//! Cloudflare, Linux servers) round every product; arm64 builds (Apple silicon) fuse them. Both
//! are here: `ma::<false>` is x86-64's, `ma::<true>` arm64's, and every multiply-add the C source
//! has is written through `ma`, so `::<false>` is the C expression exactly. The nebula builds with
//! the x86-64 results (`sin`, `cos`, `pow`), the platform Seedwall serves from. The `::<true>`
//! results matched Node 22 on an M4 (V8 12.4) for 1.1 million inputs with no difference.
//!
//! # If V8 uses libm's trig functions
//!
//! V8 has a build flag, `v8_use_libm_trig_functions` (GN; `V8_USE_LIBM_TRIG_FUNCTIONS` in the
//! code, since V8 11.x), that takes `Math.sin` and `Math.cos` from a copy of glibc's `s_sin.c` in
//! V8's tree (`third_party/glibc`) instead of fdlibm. Node's build (gyp) does not set it: Node
//! 22's results match fdlibm here. Whether workerd (Cloudflare Workers, built with Bazel) sets it
//! is not known; packages/render/src/nebula-probe.ts reports it from inside the runtime. If it
//! does:
//!
//! - `pow`, `hypot` and `round` do not change (the flag is about sin and cos only).
//! - glibc's sin and cos are correctly rounded in practice and fdlibm's are within 1 ulp, so they
//!   differ by 1 ulp on a small share of inputs. In the nebula, sin and cos give the blob
//!   rotations (written to the commands as full f32, so a 1-ulp f64 difference changes a byte
//!   only when it straddles an f32 rounding boundary, about 1 in 500 million values), and the
//!   cloud's direction and the blobs' offsets (positions, rounded to 2 decimals before they are
//!   written, so changed only when a value sits on a rounding tie). The bytes would match Seedwall's in all but a
//!   vanishing share of scenes, and the pixels in all.
//! - To match it bit for bit, this file would need glibc's `__sin`/`__cos` (its own tables and
//!   reduction) in place of fdlibm's: a port of LGPL code, so a licensing decision first.
//!
//! # Notices
//!
//! The fdlibm parts are a port of fdlibm 5.3 (`k_sin.c`, `k_cos.c`, `e_rem_pio2.c`, `e_pow.c`):
//!
//! > Copyright (C) 1993 by Sun Microsystems, Inc. All rights reserved.
//! >
//! > Developed at SunPro, a Sun Microsystems, Inc. business.
//! > Permission to use, copy, modify, and distribute this software is freely granted, provided
//! > that this notice is preserved.
//!
//! The changes V8 made to it (`src/base/ieee754.cc`) and `MathHypot` (`src/builtins/math.tq`)
//! are V8's:
//!
//! > Copyright 2016 the V8 project authors. All rights reserved.
//! >
//! > Redistribution and use in source and binary forms, with or without modification, are
//! > permitted provided that the following conditions are met:
//! >
//! > * Redistributions of source code must retain the above copyright notice, this list of
//! >   conditions and the following disclaimer.
//! > * Redistributions in binary form must reproduce the above copyright notice, this list of
//! >   conditions and the following disclaimer in the documentation and/or other materials
//! >   provided with the distribution.
//! > * Neither the name of Google Inc. nor the names of its contributors may be used to endorse
//! >   or promote products derived from this software without specific prior written permission.
//! >
//! > THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS
//! > OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF
//! > MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE
//! > COPYRIGHT OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL,
//! > EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
//! > SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
//! > HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR
//! > TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
//! > SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

// Written as fdlibm is, so it can be checked against its source line for line: the constants with
// fdlibm's digits (more than an f64 holds; some are ln 2, 2/pi, ... to the last bit) and its
// `x - x` / `(x - x) / (x - x)` for the NaN of an infinite or NaN argument.
#![allow(clippy::excessive_precision, clippy::approx_constant, clippy::eq_op)]

/// `a * b + c`, fused when `F` (arm64 V8) and rounded twice when not (x86-64 V8).
#[inline(always)]
fn ma<const F: bool>(a: f64, b: f64, c: f64) -> f64 {
    if F { a.mul_add(b, c) } else { a * b + c }
}

/// `Math.sin` as x86-64 V8 computes it.
pub fn sin(x: f64) -> f64 {
    sin_v8::<false>(x)
}

/// `Math.cos` as x86-64 V8 computes it.
pub fn cos(x: f64) -> f64 {
    cos_v8::<false>(x)
}

/// `x ** y` as x86-64 V8 computes it.
pub fn pow(x: f64, y: f64) -> f64 {
    pow_v8::<false>(x, y)
}

#[inline]
fn hi(x: f64) -> i32 {
    (x.to_bits() >> 32) as i32
}

#[inline]
fn lo(x: f64) -> u32 {
    x.to_bits() as u32
}

#[inline]
fn from_words(hi: i32, lo: u32) -> f64 {
    f64::from_bits(((hi as u32 as u64) << 32) | lo as u64)
}

#[inline]
fn with_lo(x: f64, lo: u32) -> f64 {
    from_words(hi(x), lo)
}

/// ECMAScript `Math.round`: the nearest integer, ties towards +infinity; -0 for -0.5 <= x < 0.
pub fn round(x: f64) -> f64 {
    if !x.is_finite() || x == 0.0 {
        return x;
    }
    let f = x.floor();
    // `x - f` is exact (Sterbenz) for every |x| < 2^52; above that x is an integer and f == x.
    let r = if x - f >= 0.5 { f + 1.0 } else { f };
    if r == 0.0 && x < 0.0 { -0.0 } else { r }
}

/// Seedwall's `n()` as a number: `Math.round(v * 100) / 100`.
#[inline]
pub fn q(v: f64) -> f64 {
    round(v * 100.0) / 100.0
}

/// Seedwall's noise frequency rounding: `Math.round(v * 1e6) / 1e6`.
#[inline]
pub fn qf(v: f64) -> f64 {
    round(v * 1e6) / 1e6
}

/// `Number(n(v))`: `q(v)` through a string, which turns -0 into 0.
#[inline]
pub fn qs(v: f64) -> f64 {
    q(v) + 0.0
}

// ---------- sin and cos (fdlibm) ----------

const S1: f64 = -1.666_666_666_666_663_243_48e-01;
const S2: f64 = 8.333_333_333_322_489_461_24e-03;
const S3: f64 = -1.984_126_982_985_794_931_34e-04;
const S4: f64 = 2.755_731_370_707_006_767_89e-06;
const S5: f64 = -2.505_076_025_340_686_341_95e-08;
const S6: f64 = 1.589_690_995_211_550_102_21e-10;

fn kernel_sin<const F: bool>(x: f64, y: f64, iy: bool) -> f64 {
    let ix = hi(x) & 0x7fff_ffff;
    if ix < 0x3e40_0000 && (x as i32) == 0 {
        return x;
    }
    let z = x * x;
    let v = z * x;
    let r = ma::<F>(z, ma::<F>(z, ma::<F>(z, ma::<F>(z, S6, S5), S4), S3), S2);
    if !iy {
        ma::<F>(v, ma::<F>(z, r, S1), x)
    } else {
        x - ma::<F>(-v, S1, ma::<F>(z, ma::<F>(0.5, y, -(v * r)), -y))
    }
}

const C1: f64 = 4.166_666_666_666_660_190_37e-02;
const C2: f64 = -1.388_888_888_887_410_957_49e-03;
const C3: f64 = 2.480_158_728_947_672_941_78e-05;
const C4: f64 = -2.755_731_435_139_066_330_35e-07;
const C5: f64 = 2.087_572_321_298_174_827_90e-09;
const C6: f64 = -1.135_964_755_778_819_482_65e-11;

fn kernel_cos<const F: bool>(x: f64, y: f64) -> f64 {
    let ix = hi(x) & 0x7fff_ffff;
    if ix < 0x3e40_0000 && (x as i32) == 0 {
        return 1.0;
    }
    let z = x * x;
    let r = z * ma::<F>(
        z,
        ma::<F>(z, ma::<F>(z, ma::<F>(z, ma::<F>(z, C6, C5), C4), C3), C2),
        C1,
    );
    if ix < 0x3fd3_3333 {
        1.0 - ma::<F>(0.5, z, -ma::<F>(z, r, -(x * y)))
    } else {
        let qx = if ix > 0x3fe9_0000 {
            0.28125
        } else {
            from_words(ix - 0x0020_0000, 0)
        };
        let hz = ma::<F>(0.5, z, -qx);
        let a = 1.0 - qx;
        a - (hz - ma::<F>(z, r, -(x * y)))
    }
}

const INVPIO2: f64 = 6.366_197_723_675_813_824_33e-01;
const PIO2_1: f64 = 1.570_796_326_734_125_614_17e+00;
const PIO2_1T: f64 = 6.077_100_506_506_192_249_32e-11;
const PIO2_2: f64 = 6.077_100_506_303_965_976_60e-11;
const PIO2_2T: f64 = 2.022_266_248_795_950_631_54e-21;
const PIO2_3: f64 = 2.022_266_248_711_166_455_80e-21;
const PIO2_3T: f64 = 8.478_427_660_368_899_569_97e-32;

/// `__ieee754_rem_pio2` for |x| <= 2^19 pi/2 (fdlibm's "medium" sizes): n and x - n pi/2 as y0 + y1.
/// Returns None past that (the generator never gets there: every angle it takes is under 4).
fn rem_pio2<const F: bool>(x: f64) -> Option<(i32, f64, f64)> {
    let hx = hi(x);
    let ix = hx & 0x7fff_ffff;
    if ix < 0x4002_d97c {
        // |x| < 3pi/4: one step.
        return Some(if hx > 0 {
            let mut z = x - PIO2_1;
            if ix != 0x3ff9_21fb {
                let y0 = z - PIO2_1T;
                (1, y0, (z - y0) - PIO2_1T)
            } else {
                z -= PIO2_2;
                let y0 = z - PIO2_2T;
                (1, y0, (z - y0) - PIO2_2T)
            }
        } else {
            let mut z = x + PIO2_1;
            if ix != 0x3ff9_21fb {
                let y0 = z + PIO2_1T;
                (-1, y0, (z - y0) + PIO2_1T)
            } else {
                z += PIO2_2;
                let y0 = z + PIO2_2T;
                (-1, y0, (z - y0) + PIO2_2T)
            }
        });
    }
    if ix > 0x4139_21fb {
        return None;
    }
    let t = x.abs();
    let n = ma::<F>(t, INVPIO2, 0.5) as i32;
    let fnn = n as f64;
    let mut r = ma::<F>(-fnn, PIO2_1, t);
    let mut w = fnn * PIO2_1T;
    // fdlibm skips the extra steps when x's high word is not n pi/2's (npio2_hw[n - 1]); the
    // check below gives the same result in that case (no cancellation, so i <= 16).
    let j = ix >> 20;
    let mut y0 = r - w;
    let i = j - ((hi(y0) >> 20) & 0x7ff);
    if i > 16 {
        let t = r;
        w = fnn * PIO2_2;
        r = t - w;
        w = ma::<F>(fnn, PIO2_2T, -((t - r) - w));
        y0 = r - w;
        let i = j - ((hi(y0) >> 20) & 0x7ff);
        if i > 49 {
            let t = r;
            w = fnn * PIO2_3;
            r = t - w;
            w = ma::<F>(fnn, PIO2_3T, -((t - r) - w));
            y0 = r - w;
        }
    }
    let y1 = (r - y0) - w;
    Some(if hx < 0 { (-n, -y0, -y1) } else { (n, y0, y1) })
}

/// `Math.sin` for |x| <= 2^19 pi/2 (`F`: see [`ma`]); NaN past that (never reached by the generator).
pub fn sin_v8<const F: bool>(x: f64) -> f64 {
    let ix = hi(x) & 0x7fff_ffff;
    if ix <= 0x3fe9_21fb {
        return kernel_sin::<F>(x, 0.0, false);
    }
    if ix >= 0x7ff0_0000 {
        return x - x;
    }
    match rem_pio2::<F>(x) {
        Some((n, y0, y1)) => match n & 3 {
            0 => kernel_sin::<F>(y0, y1, true),
            1 => kernel_cos::<F>(y0, y1),
            2 => -kernel_sin::<F>(y0, y1, true),
            _ => -kernel_cos::<F>(y0, y1),
        },
        None => f64::NAN,
    }
}

/// `Math.cos` for |x| <= 2^19 pi/2 (`F`: see [`ma`]); NaN past that (never reached by the generator).
pub fn cos_v8<const F: bool>(x: f64) -> f64 {
    let ix = hi(x) & 0x7fff_ffff;
    if ix <= 0x3fe9_21fb {
        return kernel_cos::<F>(x, 0.0);
    }
    if ix >= 0x7ff0_0000 {
        return x - x;
    }
    match rem_pio2::<F>(x) {
        Some((n, y0, y1)) => match n & 3 {
            0 => kernel_cos::<F>(y0, y1),
            1 => -kernel_sin::<F>(y0, y1, true),
            2 => -kernel_cos::<F>(y0, y1),
            _ => kernel_sin::<F>(y0, y1, true),
        },
        None => f64::NAN,
    }
}

// ---------- pow (fdlibm) ----------

const BP: [f64; 2] = [1.0, 1.5];
const DP_H: [f64; 2] = [0.0, 5.849_624_872_207_641_601_56e-01];
const DP_L: [f64; 2] = [0.0, 1.350_039_202_129_748_971_28e-08];
const TWO53: f64 = 9_007_199_254_740_992.0;
const HUGE: f64 = 1.0e300;
const TINY: f64 = 1.0e-300;
const L1: f64 = 5.999_999_999_999_946_487_25e-01;
const L2: f64 = 4.285_714_285_785_501_842_52e-01;
const L3: f64 = 3.333_333_298_183_774_329_18e-01;
const L4: f64 = 2.727_281_238_085_340_064_89e-01;
const L5: f64 = 2.306_607_457_755_617_540_67e-01;
const L6: f64 = 2.069_750_178_003_384_177_84e-01;
const P1: f64 = 1.666_666_666_666_660_190_37e-01;
const P2: f64 = -2.777_777_777_701_559_338_42e-03;
const P3: f64 = 6.613_756_321_437_934_361_17e-05;
const P4: f64 = -1.653_390_220_546_525_153_90e-06;
const P5: f64 = 4.138_136_797_057_238_460_39e-08;
const LG2: f64 = 6.931_471_805_599_452_862_27e-01;
const LG2_H: f64 = 6.931_471_824_645_996_093_75e-01;
const LG2_L: f64 = -1.904_654_299_957_768_045_25e-09;
const OVT: f64 = 8.008_566_259_537_294_437_2e-17;
const CP: f64 = 9.617_966_939_259_755_543_29e-01;
const CP_H: f64 = 9.617_967_009_544_372_558_59e-01;
const CP_L: f64 = -7.028_461_650_952_758_265_16e-09;
const IVLN2: f64 = 1.442_695_040_888_963_387_00e+00;
const IVLN2_H: f64 = 1.442_695_021_629_333_496_09e+00;
const IVLN2_L: f64 = 1.925_962_991_126_617_468_87e-08;

/// `x ** y` as V8 computes it (`F`: see [`ma`]; fdlibm's `__ieee754_pow`, with ECMAScript's NaN for y = NaN and
/// for (+-1) ** +-infinity).
pub fn pow_v8<const F: bool>(x: f64, y: f64) -> f64 {
    if y.is_nan() || (y.is_infinite() && (x == 1.0 || x == -1.0)) {
        return f64::NAN;
    }
    let (hx, lx) = (hi(x), lo(x));
    let (hy, ly) = (hi(y), lo(y));
    let mut ix = hx & 0x7fff_ffff;
    let iy = hy & 0x7fff_ffff;

    if (iy as u32 | ly) == 0 {
        return 1.0;
    }
    if ix > 0x7ff0_0000
        || (ix == 0x7ff0_0000 && lx != 0)
        || iy > 0x7ff0_0000
        || (iy == 0x7ff0_0000 && ly != 0)
    {
        return x + y;
    }

    // yisint: 0 not an integer, 1 odd, 2 even (only needed for x < 0).
    let mut yisint = 0;
    if hx < 0 {
        if iy >= 0x4340_0000 {
            yisint = 2;
        } else if iy >= 0x3ff0_0000 {
            let k = (iy >> 20) - 0x3ff;
            if k > 20 {
                let j = ly >> (52 - k);
                if (j << (52 - k)) == ly {
                    yisint = 2 - (j & 1) as i32;
                }
            } else if ly == 0 {
                let j = iy >> (20 - k);
                if (j << (20 - k)) == iy {
                    yisint = 2 - (j & 1);
                }
            }
        }
    }

    if ly == 0 {
        if iy == 0x7ff0_0000 {
            return if ((ix - 0x3ff0_0000) as u32 | lx) == 0 {
                y - y
            } else if ix >= 0x3ff0_0000 {
                if hy >= 0 { y } else { 0.0 }
            } else if hy < 0 {
                -y
            } else {
                0.0
            };
        }
        if iy == 0x3ff0_0000 {
            return if hy < 0 { 1.0 / x } else { x };
        }
        if hy == 0x4000_0000 {
            return x * x;
        }
        if hy == 0x3fe0_0000 && hx >= 0 {
            return x.sqrt();
        }
    }

    let mut ax = x.abs();
    if lx == 0 && (ix == 0x7ff0_0000 || ix == 0 || ix == 0x3ff0_0000) {
        let mut z = ax;
        if hy < 0 {
            z = 1.0 / z;
        }
        if hx < 0 {
            if ((ix - 0x3ff0_0000) | yisint) == 0 {
                z = (z - z) / (z - z);
            } else if yisint == 1 {
                z = -z;
            }
        }
        return z;
    }

    let mut n = ((hx as u32) >> 31) as i32 ^ 1;
    // fdlibm: n = (hx >> 31) + 1, so 0 for x < 0 and 1 otherwise.
    if (n | yisint) == 0 {
        return (x - x) / (x - x);
    }
    let mut s = 1.0;
    if (n | (yisint - 1)) == 0 {
        s = -1.0;
    }

    let (t1, t2);
    if iy > 0x41e0_0000 {
        if iy > 0x43f0_0000 {
            if ix <= 0x3fef_ffff {
                return if hy < 0 { HUGE * HUGE } else { TINY * TINY };
            }
            if ix >= 0x3ff0_0000 {
                return if hy > 0 { HUGE * HUGE } else { TINY * TINY };
            }
        }
        if ix < 0x3fef_ffff {
            return if hy < 0 {
                s * HUGE * HUGE
            } else {
                s * TINY * TINY
            };
        }
        if ix > 0x3ff0_0000 {
            return if hy > 0 {
                s * HUGE * HUGE
            } else {
                s * TINY * TINY
            };
        }
        let t = ax - 1.0;
        let w = (t * t) * ma::<F>(-t, ma::<F>(-t, 0.25, 0.333_333_333_333_333_333_333_3), 0.5);
        let u = IVLN2_H * t;
        let v = ma::<F>(t, IVLN2_L, -(w * IVLN2));
        let a = with_lo(u + v, 0);
        t1 = a;
        t2 = v - (a - u);
    } else {
        n = 0;
        if ix < 0x0010_0000 {
            ax *= TWO53;
            n -= 53;
            ix = hi(ax);
        }
        n += (ix >> 20) - 0x3ff;
        let j = ix & 0x000f_ffff;
        ix = j | 0x3ff0_0000;
        let k: usize;
        if j <= 0x3988e {
            k = 0;
        } else if j < 0xbb67a {
            k = 1;
        } else {
            k = 0;
            n += 1;
            ix -= 0x0010_0000;
        }
        ax = from_words(ix, lo(ax));

        let u = ax - BP[k];
        let v = 1.0 / (ax + BP[k]);
        let ss = u * v;
        let s_h = with_lo(ss, 0);
        let t_h = from_words(
            ((ix >> 1) | 0x2000_0000) + 0x0008_0000 + ((k as i32) << 18),
            0,
        );
        let t_l = ax - (t_h - BP[k]);
        let s_l = v * ma::<F>(-s_h, t_l, ma::<F>(-s_h, t_h, u));
        let mut s2 = ss * ss;
        let mut r = s2
            * s2
            * ma::<F>(
                s2,
                ma::<F>(
                    s2,
                    ma::<F>(s2, ma::<F>(s2, ma::<F>(s2, L6, L5), L4), L3),
                    L2,
                ),
                L1,
            );
        r = ma::<F>(s_l, s_h + ss, r);
        s2 = s_h * s_h;
        let t_h = with_lo(3.0 + s2 + r, 0);
        let t_l = r - ((t_h - 3.0) - s2);
        let u = s_h * t_h;
        let v = ma::<F>(s_l, t_h, t_l * ss);
        let p_h = with_lo(u + v, 0);
        let p_l = v - (p_h - u);
        let z_h = CP_H * p_h;
        let z_l = ma::<F>(CP_L, p_h, p_l * CP) + DP_L[k];
        let t = n as f64;
        let a = with_lo(((z_h + z_l) + DP_H[k]) + t, 0);
        t1 = a;
        t2 = z_l - (((a - t) - DP_H[k]) - z_h);
    }

    let y1 = with_lo(y, 0);
    let p_l = ma::<F>(y - y1, t1, y * t2);
    let mut p_h = y1 * t1;
    let mut z = p_l + p_h;
    let (j, i) = (hi(z), lo(z));
    if j >= 0x4090_0000 {
        if ((j - 0x4090_0000) as u32 | i) != 0 || p_l + OVT > z - p_h {
            return s * HUGE * HUGE;
        }
    } else if (j & 0x7fff_ffff) >= 0x4090_cc00
        && (((j as u32).wrapping_sub(0xc090_cc00)) | i != 0 || p_l <= z - p_h)
    {
        return s * TINY * TINY;
    }
    let i = j & 0x7fff_ffff;
    let mut k = (i >> 20) - 0x3ff;
    let mut n = 0i32;
    if i > 0x3fe0_0000 {
        n = j.wrapping_add(0x0010_0000 >> (k + 1));
        k = ((n & 0x7fff_ffff) >> 20) - 0x3ff;
        let t = from_words(n & !(0x000f_ffff >> k), 0);
        n = ((n & 0x000f_ffff) | 0x0010_0000) >> (20 - k);
        if j < 0 {
            n = -n;
        }
        p_h -= t;
    }
    let t = with_lo(p_l + p_h, 0);
    let u = t * LG2_H;
    let v = ma::<F>(p_l - (t - p_h), LG2, t * LG2_L);
    z = u + v;
    let w = v - (z - u);
    let t = z * z;
    let t1 = ma::<F>(
        -t,
        ma::<F>(t, ma::<F>(t, ma::<F>(t, ma::<F>(t, P5, P4), P3), P2), P1),
        z,
    );
    // V8's port groups this as z t1 / ((t1 - 2) - (w + z w)), not fdlibm's z t1 / (t1 - 2) - (w + z w).
    let r = (z * t1) / ((t1 - 2.0) - ma::<F>(z, w, w));
    z = 1.0 - (r - z);
    let mut j = hi(z);
    j = j.wrapping_add(n << 20);
    if (j >> 20) <= 0 {
        z = scalbn(z, n);
    } else {
        z = from_words(j, lo(z));
    }
    s * z
}

/// fdlibm's `scalbn` (x * 2^n, correctly rounded into subnormals).
fn scalbn(mut x: f64, n: i32) -> f64 {
    let mut hx = hi(x);
    let mut k = (hx & 0x7ff0_0000) >> 20;
    if k == 0 {
        if (lo(x) | (hx & 0x7fff_ffff) as u32) == 0 {
            return x;
        }
        x *= TWO54;
        hx = hi(x);
        k = ((hx & 0x7ff0_0000) >> 20) - 54;
        if n < -50000 {
            return TINY * x;
        }
    }
    if k == 0x7ff {
        return x + x;
    }
    let k = k as i64 + n as i64;
    if k > 0x7fe {
        return HUGE * HUGE.copysign(x);
    }
    if k > 0 {
        return from_words((hx & !0x7ff0_0000) | ((k as i32) << 20), lo(x));
    }
    if k <= -54 {
        return if n > 50000 {
            HUGE * HUGE.copysign(x)
        } else {
            TINY * TINY.copysign(x)
        };
    }
    let k = k + 54;
    from_words((hx & !0x7ff0_0000) | ((k as i32) << 20), lo(x)) * TWOM54
}

const TWO54: f64 = 1.801_439_850_948_198_4e16;
const TWOM54: f64 = 5.551_115_123_125_782_702_12e-17;

// ---------- hypot (V8's builtin) ----------

/// `Math.hypot(a, b)` as V8's builtin computes it.
pub fn hypot(a: f64, b: f64) -> f64 {
    let (x, y) = (a.abs(), b.abs());
    if x == f64::INFINITY || y == f64::INFINITY {
        return f64::INFINITY;
    }
    if a.is_nan() || b.is_nan() {
        return f64::NAN;
    }
    let max = if y > x { y } else { x };
    if max == 0.0 {
        return 0.0;
    }
    let mut sum = 0.0;
    let mut compensation = 0.0;
    for v in [x, y] {
        let n = v / max;
        let summand = n * n - compensation;
        let preliminary = sum + summand;
        compensation = (preliminary - sum) - summand;
        sum = preliminary;
    }
    sum.sqrt() * max
}
