//! PNG encoding of a rendered frame.
//!
//! Input is always premultiplied RGBA8, the renderer's working format. PNG stores straight
//! (unpremultiplied) alpha, so with `alpha == true` pixels are demultiplied on the way out
//! (tiny-skia's rounding, as resvg does). With
//! `alpha == false` the alpha byte is dropped and the colour bytes are written as they are, which
//! is only right for an opaque image: callers composite onto an opaque background first.
//!
//! "speed" is written here, with no compressor: filter type 0 on every row, the zlib stream as
//! stored (uncompressed) deflate blocks holding whole rows (11 rows of a 1920 pixel RGB image per
//! block), one IDAT chunk, the CRC-32 by folding and the Adler-32 in SIMD
//! (`crate::simd::checksum`). For noisy images such as the nebula this is also smaller than a
//! fast compressor's output, which expands incompressible data.
//!
//! "small" filters each row with the type whose residuals look cheapest (Sub, Up, Average or
//! Paeth) and compresses the rows with Pigment's own deflate (`crate::deflate`).

use crate::cmd::MAX_SIZE;
use crate::deflate;
use crate::geom;
use crate::profile::{self, Stage};
use crate::simd::checksum::{self, FOLD_SPAN, Fold};

/// Why a buffer could not be encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EncodeError {
    /// Width or height is 0 or above the canvas limit.
    Size,
    /// The buffer is not `w * h * 4` bytes.
    Length,
    /// The PNG writer failed. No longer returned: both encoders are Pigment's own and cannot
    /// fail once the size and length are checked.
    Png,
}

impl std::fmt::Display for EncodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            EncodeError::Size => "image width and height must each be 1 to 8192",
            EncodeError::Length => "rgba buffer is not width * height * 4 bytes",
            EncodeError::Png => "png encoding failed",
        })
    }
}

impl std::error::Error for EncodeError {}

/// PNG encoding speed/size trade-off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncodeMode {
    /// Filtered rows (the cheapest-looking type per row) compressed with Pigment's own deflate.
    /// Smaller files.
    Small,
    /// No filtering, no compression (stored deflate blocks). Larger files, least CPU.
    Speed,
}

/// Encodes a `w` x `h` premultiplied RGBA8 buffer as PNG: RGBA when `alpha`, else RGB.
///
/// # Errors
/// If `w` or `h` is outside `1..=MAX_SIZE`, or `rgba` is not exactly `w * h * 4` bytes. No input
/// makes this function panic.
pub fn encode_png(
    rgba: &[u8],
    w: u32,
    h: u32,
    alpha: bool,
    mode: EncodeMode,
) -> Result<Vec<u8>, EncodeError> {
    let _p = profile::span(Stage::Encode);
    if !(1..=MAX_SIZE).contains(&w) || !(1..=MAX_SIZE).contains(&h) {
        return Err(EncodeError::Size);
    }
    let px = w as usize * h as usize;
    if rgba.len() != px * 4 {
        return Err(EncodeError::Length);
    }
    Ok(match mode {
        EncodeMode::Small => small_png(rgba, w, h, alpha),
        EncodeMode::Speed => speed_png(rgba, w as usize, h as usize, alpha),
    })
}

/// The "small" PNG: each row filtered with the type that looks cheapest, then compressed with
/// Pigment's own deflate (`crate::deflate`) into one IDAT.
fn small_png(rgba: &[u8], w: u32, h: u32, alpha: bool) -> Vec<u8> {
    let raw = filtered(rgba, w as usize, h as usize, alpha);
    let mut out = Vec::with_capacity(raw.len() / 2 + 64);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = [0u8; 13];
    ihdr[..4].copy_from_slice(&w.to_be_bytes());
    ihdr[4..8].copy_from_slice(&h.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = if alpha { 6 } else { 2 }; // RGBA or RGB; compression, filter, interlace 0
    let mut chunk = [0u8; 25];
    put_chunk(&mut chunk, b"IHDR", &ihdr);
    out.extend_from_slice(&chunk);
    // IDAT: its length is known once the stream is written.
    let idat = out.len();
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(b"IDAT");
    deflate::zlib(&raw, &mut out);
    let len = out.len() - idat - 8;
    out[idat..idat + 4].copy_from_slice(&(len as u32).to_be_bytes());
    let crc_span = profile::span(Stage::Crc);
    let crc = crc32(0, &out[idat + 4..]);
    drop(crc_span);
    out.extend_from_slice(&crc.to_be_bytes());
    let mut end = [0u8; 12];
    put_chunk(&mut end, b"IEND", &[]);
    out.extend_from_slice(&end);
    out
}

/// The PNG scanlines of a `w` x `h` premultiplied RGBA buffer, each a filter type byte and the
/// row filtered with it (PNG 9.2), as the zlib stream holds them.
fn filtered(rgba: &[u8], w: usize, h: usize, alpha: bool) -> Vec<u8> {
    let bpp = if alpha { 4 } else { 3 };
    let stride = w * bpp;
    let mut raw = vec![0u8; (stride + 1) * h];
    // The row above (zero above the first row) and this row, as PNG pixels.
    let (mut prev, mut cur) = (vec![0u8; stride], vec![0u8; stride]);
    for (src, dst) in rgba
        .chunks_exact(w * 4)
        .zip(raw.chunks_exact_mut(stride + 1))
    {
        put_row(&mut cur, src, alpha);
        let (ty, out) = dst.split_first_mut().expect("a row has its filter byte");
        *ty = filter_row(out, &cur, &prev, bpp);
        std::mem::swap(&mut prev, &mut cur);
    }
    raw
}

/// The Paeth predictor (PNG 9.4) of `a` (left), `b` (above) and `c` (above left).
#[inline(always)]
fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (a16, b16, c16) = (i16::from(a), i16::from(b), i16::from(c));
    let pa = (b16 - c16).abs();
    let pb = (a16 - c16).abs();
    let pc = (a16 + b16 - 2 * c16).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// PNG filter types.
const SUB: u8 = 1;
const UP: u8 = 2;
const AVG: u8 = 3;
const PAETH: u8 = 4;

/// The prediction of filter type `ty` from `a` (left), `b` (above) and `c` (above left).
#[inline(always)]
fn predict(ty: u8, a: u8, b: u8, c: u8) -> u8 {
    match ty {
        SUB => a,
        UP => b,
        AVG => avg(a, b),
        PAETH => paeth(a, b, c),
        _ => 0,
    }
}

/// Bytes per step of the filter loops: plain fixed-size loops the compiler turns into SIMD.
const LANES: usize = 16;

/// A residual's cost: its magnitude as a signed byte.
#[inline(always)]
fn cost(r: u8) -> u8 {
    (r as i8).unsigned_abs()
}

/// The Average filter's prediction, `(a + b) / 2` without leaving bytes.
#[inline(always)]
fn avg(a: u8, b: u8) -> u8 {
    (a & b) + ((a ^ b) >> 1)
}

/// The 16 bytes at `i`.
#[inline(always)]
fn lanes(s: &[u8], i: usize) -> &[u8; LANES] {
    s[i..i + LANES].try_into().expect("16 bytes")
}

/// Filters `cur` (the row above is `prev`, `bpp` bytes per pixel) into `out` with the type whose
/// residuals have the smallest sum of magnitudes (as signed bytes), the usual heuristic (PNG
/// specification, 12.8). Returns the type.
fn filter_row(out: &mut [u8], cur: &[u8], prev: &[u8], bpp: usize) -> u8 {
    let n = cur.len();
    // [Sub, Up, Avg, Paeth]. The first pixel has no left neighbour (`a` = `c` = 0).
    let mut sum = [0u32; 4];
    for (&x, &b) in cur[..bpp].iter().zip(&prev[..bpp]) {
        sum[0] += u32::from(cost(x));
        sum[1] += u32::from(cost(x.wrapping_sub(b)));
        sum[2] += u32::from(cost(x.wrapping_sub(b / 2)));
        sum[3] += u32::from(cost(x.wrapping_sub(b)));
    }
    // Lane sums in u16, added up every 256 steps (256 * 128 fits).
    let mut acc = [[0u16; LANES]; 4];
    let mut i = bpp;
    let mut steps = 0;
    while i + LANES <= n {
        let (x, a) = (lanes(cur, i), lanes(cur, i - bpp));
        let (b, c) = (lanes(prev, i), lanes(prev, i - bpp));
        for k in 0..LANES {
            acc[0][k] += u16::from(cost(x[k].wrapping_sub(a[k])));
            acc[1][k] += u16::from(cost(x[k].wrapping_sub(b[k])));
            acc[2][k] += u16::from(cost(x[k].wrapping_sub(avg(a[k], b[k]))));
            acc[3][k] += u16::from(cost(x[k].wrapping_sub(paeth(a[k], b[k], c[k]))));
        }
        i += LANES;
        steps += 1;
        if steps == 256 {
            add_lanes(&mut sum, &mut acc);
            steps = 0;
        }
    }
    add_lanes(&mut sum, &mut acc);
    for i in i..n {
        let (x, a, b, c) = (cur[i], cur[i - bpp], prev[i], prev[i - bpp]);
        sum[0] += u32::from(cost(x.wrapping_sub(a)));
        sum[1] += u32::from(cost(x.wrapping_sub(b)));
        sum[2] += u32::from(cost(x.wrapping_sub(avg(a, b))));
        sum[3] += u32::from(cost(x.wrapping_sub(paeth(a, b, c))));
    }
    let mut ty = SUB;
    for (k, &s) in sum.iter().enumerate() {
        if s < sum[usize::from(ty - 1)] {
            ty = k as u8 + 1;
        }
    }
    apply_filter(ty, out, cur, prev, bpp);
    ty
}

/// Adds the lane sums into `sum` and clears them.
fn add_lanes(sum: &mut [u32; 4], acc: &mut [[u16; LANES]; 4]) {
    for (s, a) in sum.iter_mut().zip(acc.iter_mut()) {
        *s += a.iter().map(|&v| u32::from(v)).sum::<u32>();
        *a = [0; LANES];
    }
}

/// Writes `cur` filtered with type `ty` into `out`.
fn apply_filter(ty: u8, out: &mut [u8], cur: &[u8], prev: &[u8], bpp: usize) {
    let n = cur.len();
    for i in 0..bpp {
        out[i] = cur[i].wrapping_sub(predict(ty, 0, prev[i], 0));
    }
    let mut i = bpp;
    // One loop per type, each a fixed-size inner loop.
    macro_rules! each {
        (|$x:ident, $a:ident, $b:ident, $c:ident| $e:expr) => {{
            while i + LANES <= n {
                let (x, a) = (lanes(cur, i), lanes(cur, i - bpp));
                let (b, c) = (lanes(prev, i), lanes(prev, i - bpp));
                let o: &mut [u8; LANES] = (&mut out[i..i + LANES]).try_into().expect("16 bytes");
                for k in 0..LANES {
                    let ($x, $a, $b, $c) = (x[k], a[k], b[k], c[k]);
                    o[k] = $e;
                }
                i += LANES;
            }
            for i in i..n {
                let ($x, $a, $b, $c) = (cur[i], cur[i - bpp], prev[i], prev[i - bpp]);
                out[i] = $e;
            }
        }};
    }
    match ty {
        SUB => each!(|x, a, _b, _c| x.wrapping_sub(a)),
        UP => each!(|x, _a, b, _c| x.wrapping_sub(b)),
        AVG => each!(|x, a, b, _c| x.wrapping_sub(avg(a, b))),
        PAETH => each!(|x, a, b, c| x.wrapping_sub(paeth(a, b, c))),
        _ => each!(|x, _a, _b, _c| x),
    }
}

/// A premultiplied pixel as straight RGBA, with tiny-skia's demultiply (as resvg writes PNGs).
#[inline(always)]
fn straight(p: &[u8; 4]) -> [u8; 4] {
    let a = p[3];
    if a == 255 {
        return *p;
    }
    // Channels above alpha are not valid premultiplied colour; clamp them to alpha first.
    geom::demultiply([p[0].min(a), p[1].min(a), p[2].min(a), a])
}

/// One row of premultiplied RGBA as PNG pixels: RGB, or straight RGBA with `alpha`.
fn put_row(dst: &mut [u8], src: &[u8], alpha: bool) {
    let src = src.as_chunks::<4>().0;
    if alpha {
        for (d, p) in dst.as_chunks_mut::<4>().0.iter_mut().zip(src) {
            *d = straight(p);
        }
    } else {
        crate::simd::pack::rgba_to_rgb(dst, src.as_flattened());
    }
}

/// A stored deflate block holds at most this many bytes (RFC 1951).
const STORED_MAX: usize = 65535;

/// A stored block's 5-byte header: BFINAL and type 00, then LEN and NLEN, little-endian.
fn stored_header(last: bool, len: usize) -> [u8; 5] {
    let l = (len as u16).to_le_bytes();
    let n = (!(len as u16)).to_le_bytes();
    [u8::from(last), l[0], l[1], n[0], n[1]]
}

/// The "speed" PNG of a `w` x `h` premultiplied RGBA buffer (`w * h * 4` bytes, both sizes at
/// least 1; not limited to `MAX_SIZE`): signature, IHDR, one IDAT of stored blocks, IEND.
fn speed_png(rgba: &[u8], w: usize, h: usize, alpha: bool) -> Vec<u8> {
    let mut png = SpeedPng::new(w, h, alpha);
    for row in rgba.chunks_exact(w * 4) {
        png.row(row);
    }
    png.finish()
}

/// The "speed" PNG written row by row, in order (`crate::coarse` passes each final row as it is
/// made). The layout is fixed by the size alone, so the output is written front to back into a
/// buffer reserved once, whole, and zeroed only a block at a time as it is reached rather than
/// whole up front. Each stored block, once its last row is in, is summed (Adler-32) and folded
/// into the IDAT's CRC-32 (its whole vectors) while it is still in cache, so nothing reads the
/// output back from memory at the end.
pub(crate) struct SpeedPng {
    out: Vec<u8>,
    w: usize,
    h: usize,
    alpha: bool,
    /// Bytes per PNG row (filter byte included).
    row: usize,
    /// Whole rows per stored block (0: a row is longer than a block).
    per: usize,
    blocks: usize,
    /// Rows written, and rows written in the current block and its first payload byte.
    y: usize,
    in_block: usize,
    block_at: usize,
    block: usize,
    s1: u32,
    s2: u32,
    /// The IDAT's CRC (from its type on) as far as `out` is written, in whole vectors: `None`
    /// when the IDAT is too short to fold (its CRC is then taken at the end).
    fold: Option<Fold>,
    /// Rows longer than a stored block: kept as RGBA and written at the end.
    long: Vec<u8>,
}

/// Where the IDAT's type (the start of its CRC) is: after the signature, IHDR and its length.
const IDAT_TYPE: usize = 8 + 25 + 4;

impl SpeedPng {
    pub(crate) fn new(w: usize, h: usize, alpha: bool) -> SpeedPng {
        let _p = profile::span(Stage::Encode);
        let ch = if alpha { 4 } else { 3 };
        let row = 1 + w * ch;
        let raw = row * h;
        // Whole rows per block when a row fits in one; else rows run across 65535-byte blocks.
        let per = STORED_MAX / row;
        let block = if per > 0 { per * row } else { STORED_MAX };
        let blocks = raw.div_ceil(block);
        let zlen = 2 + raw + 5 * blocks + 4;
        let mut out = Vec::with_capacity(8 + 25 + 12 + zlen + 12);

        out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        let mut ihdr = [0u8; 13];
        ihdr[..4].copy_from_slice(&(w as u32).to_be_bytes());
        ihdr[4..8].copy_from_slice(&(h as u32).to_be_bytes());
        ihdr[8] = 8; // bit depth
        ihdr[9] = if alpha { 6 } else { 2 }; // RGBA or RGB; compression, filter, interlace 0
        let mut chunk = [0u8; 25];
        put_chunk(&mut chunk, b"IHDR", &ihdr);
        out.extend_from_slice(&chunk);
        out.extend_from_slice(&(zlen as u32).to_be_bytes());
        out.extend_from_slice(b"IDAT");
        out.extend_from_slice(&[0x78, 0x01]);
        // The CRC covers the type and the zlib stream.
        let fold = ((4 + zlen) / 16 > FOLD_SPAN + 1).then(|| Fold::new(!0));
        SpeedPng {
            out,
            w,
            h,
            alpha,
            row,
            per,
            blocks,
            y: 0,
            in_block: 0,
            block_at: 0,
            block: 0,
            s1: 1,
            s2: 0,
            fold,
            long: Vec::new(),
        }
    }

    /// Bytes per input row (premultiplied RGBA).
    pub(crate) fn src_row(&self) -> usize {
        self.w * 4
    }

    /// The next row, `w` premultiplied RGBA pixels.
    pub(crate) fn row(&mut self, rgba: &[u8]) {
        let _p = profile::span(Stage::Encode);
        if self.y >= self.h {
            return;
        }
        if self.per == 0 {
            self.long.extend_from_slice(&rgba[..self.w * 4]);
            self.y += 1;
            return;
        }
        if self.in_block == 0 {
            let rows = self.per.min(self.h - self.y);
            let last = self.block + 1 == self.blocks;
            self.out
                .extend_from_slice(&stored_header(last, rows * self.row));
            self.block_at = self.out.len();
            // Zeroed here, a block at a time (filter bytes 0: type None), so its memory is in
            // cache when the rows fill it.
            self.out.resize(self.block_at + rows * self.row, 0);
        }
        let at = self.block_at + self.in_block * self.row;
        put_row(
            &mut self.out[at + 1..at + self.row],
            &rgba[..self.w * 4],
            self.alpha,
        );
        self.y += 1;
        self.in_block += 1;
        if self.in_block == self.per || self.y == self.h {
            {
                let _a = profile::span(Stage::Adler);
                checksum::adler(&mut self.s1, &mut self.s2, &self.out[self.block_at..]);
            }
            self.fold_written();
            self.in_block = 0;
            self.block += 1;
        }
    }

    /// Folds the whole vectors of the IDAT written since the last call into its CRC.
    fn fold_written(&mut self) {
        if let Some(fold) = self.fold.as_mut() {
            let _c = profile::span(Stage::Crc);
            let from = IDAT_TYPE + fold.fed() * 16;
            fold.add(self.out[from..].as_chunks::<16>().0);
        }
    }

    /// The PNG, once every row is in.
    pub(crate) fn finish(mut self) -> Vec<u8> {
        let _p = profile::span(Stage::Encode);
        if self.per == 0 {
            self.long_rows();
        }
        self.out
            .extend_from_slice(&((self.s2 << 16) | self.s1).to_be_bytes());
        self.fold_written();
        let crc_span = profile::span(Stage::Crc);
        let idat = &self.out[IDAT_TYPE..];
        let crc = match &self.fold {
            Some(fold) => !crc_finish(fold, &idat[fold.fed() * 16..]),
            None => crc32(0, idat),
        };
        drop(crc_span);
        self.out.extend_from_slice(&crc.to_be_bytes());
        let mut end = [0u8; 12];
        put_chunk(&mut end, b"IEND", &[]);
        self.out.extend_from_slice(&end);
        debug_assert_eq!(self.out.len(), self.out.capacity());
        self.out
    }

    /// Rows longer than a stored block run across 65535-byte blocks.
    fn long_rows(&mut self) {
        let raw = self.row * self.h;
        let mut line = vec![0u8; self.row];
        let (mut written, mut left) = (0usize, 0usize);
        let (mut s1, mut s2) = (self.s1, self.s2);
        for src in self.long.chunks_exact(self.w * 4) {
            put_row(&mut line[1..], src, self.alpha);
            let mut rest = &line[..];
            while !rest.is_empty() {
                if left == 0 {
                    left = (raw - written).min(STORED_MAX);
                    self.out
                        .extend_from_slice(&stored_header(written + left == raw, left));
                }
                let n = left.min(rest.len());
                self.out.extend_from_slice(&rest[..n]);
                checksum::adler(&mut s1, &mut s2, &rest[..n]);
                (left, written, rest) = (left - n, written + n, &rest[n..]);
            }
        }
        (self.s1, self.s2) = (s1, s2);
    }
}

/// Writes a whole chunk (length, type, data, CRC) into `dst`, which is exactly its size.
fn put_chunk(dst: &mut [u8], ty: &[u8; 4], data: &[u8]) {
    let n = data.len();
    dst[..4].copy_from_slice(&(n as u32).to_be_bytes());
    dst[4..8].copy_from_slice(ty);
    dst[8..8 + n].copy_from_slice(data);
    let crc = crc32(0, &dst[4..8 + n]);
    dst[8 + n..].copy_from_slice(&crc.to_be_bytes());
}

/// The CRC-32 byte table (reflected polynomial 0xEDB88320), built at compile time. Only the
/// fold's last 4800 bytes and short inputs go through it.
const CRC_TABLE: [u32; 256] = {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
};

/// The CRC register after `data`, from register `reg` (not inverted).
fn crc_bytes(mut reg: u32, data: &[u8]) -> u32 {
    for &b in data {
        reg = CRC_TABLE[((reg ^ u32::from(b)) & 0xFF) as usize] ^ (reg >> 8);
    }
    reg
}

/// zlib's `crc32(crc, data)`: the CRC-32 of `data` continued from `crc` (0 to start), as PNG
/// chunks use it. Folds (`crate::simd::checksum::Fold`) when `data` is longer than its history.
pub fn crc32(crc: u32, data: &[u8]) -> u32 {
    let reg = !crc;
    if data.len() / 16 <= FOLD_SPAN + 1 {
        return !crc_bytes(reg, data);
    }
    let (vectors, rest) = data.as_chunks::<16>();
    let mut fold = Fold::new(reg);
    fold.add(vectors);
    !crc_finish(&fold, rest)
}

/// The CRC register after a folded message (`fold`, at least `FOLD_SPAN` vectors) and then
/// `rest`, its last partial vector.
fn crc_finish(fold: &Fold, rest: &[u8]) -> u32 {
    let mut tail = [[0u8; 16]; FOLD_SPAN];
    fold.finish(&mut tail);
    crc_bytes(crc_bytes(0, tail.as_flattened()), rest)
}

/// zlib's `adler32(adler, data)`: the Adler-32 of `data` continued from `adler` (1 to start).
pub fn adler32(adler: u32, data: &[u8]) -> u32 {
    let (mut s1, mut s2) = (adler & 0xFFFF, adler >> 16);
    // A value from outside may hold sums at or above the modulus; zlib reduces them too.
    s1 %= checksum::ADLER_BASE;
    s2 %= checksum::ADLER_BASE;
    checksum::adler(&mut s1, &mut s2, data);
    (s2 << 16) | s1
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bit-at-a-time CRC-32 (reflected, polynomial 0xEDB88320), zlib's `crc32(crc, data)`.
    fn crc32_ref(crc: u32, data: &[u8]) -> u32 {
        let mut c = !crc;
        for &b in data {
            c ^= u32::from(b);
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
        }
        !c
    }

    /// Byte-at-a-time Adler-32, zlib's `adler32(adler, data)`.
    fn adler32_ref(adler: u32, data: &[u8]) -> u32 {
        let (mut a, mut b) = (adler & 0xFFFF, adler >> 16);
        for &x in data {
            a = (a + u32::from(x)) % 65521;
            b = (b + a) % 65521;
        }
        (b << 16) | a
    }

    fn random_bytes(n: usize, seed: u64) -> Vec<u8> {
        let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        (0..n)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                (s >> 32) as u8
            })
            .collect()
    }

    /// 1080p RGB scanlines with their filter bytes: the size of the nebula's IDAT payload.
    const FRAME_1080P: usize = 1080 * (1 + 1920 * 3);

    fn lengths() -> Vec<usize> {
        let mut v = vec![
            0, 1, 2, 3, 4, 5, 7, 15, 16, 17, 31, 33, 255, 4095, 4096, 4097,
        ];
        // Around the fold's threshold (300 vectors of history), 512 vectors, and the fold's
        // segments of 4096 vectors (one and two whole segments before the last 300).
        for base in [
            300 * 16,
            302 * 16,
            512 * 16,
            812 * 16,
            65536,
            (4096 + 300) * 16,
            (8192 + 300) * 16,
        ] {
            v.extend([base - 1, base, base + 1, base + 7, base + 15, base + 17]);
        }
        v.extend([100_003, 1 << 20, FRAME_1080P]);
        v
    }

    #[test]
    fn crc32_known_vectors() {
        assert_eq!(crc32(0, b""), 0);
        assert_eq!(crc32(0, b"a"), 0xE8B7_BE43);
        assert_eq!(crc32(0, b"123456789"), 0xCBF4_3926);
        assert_eq!(
            crc32(0, b"The quick brown fox jumps over the lazy dog"),
            0x414F_A339
        );
        assert_eq!(crc32(0, b"IEND"), 0xAE42_6082);
        assert_eq!(crc32_ref(0, b"123456789"), 0xCBF4_3926, "the reference");
    }

    #[test]
    fn crc32_matches_the_scalar_reference() {
        for (k, n) in lengths().into_iter().enumerate() {
            let d = random_bytes(n, k as u64 + 1);
            assert_eq!(crc32(0, &d), crc32_ref(0, &d), "length {n}");
            // Continuing from a running value, as the IDAT chunk does after its type.
            let start = crc32_ref(0, b"IDAT");
            assert_eq!(
                crc32(start, &d),
                crc32_ref(start, &d),
                "length {n} continued"
            );
        }
        // All-0xFF and all-zero frames (the fold's XORs cancel in neither).
        for fill in [0u8, 0xFF] {
            let d = vec![fill; 300 * 16 * 3 + 5];
            assert_eq!(crc32(0, &d), crc32_ref(0, &d), "fill {fill}");
        }
    }

    #[test]
    fn crc_fold_fed_in_pieces_matches_the_reference() {
        // The "speed" writer feeds its output as it goes, in pieces of any size: one vector,
        // a row's worth, past a buffer segment (4096 vectors), and the rest.
        let d = random_bytes((4096 * 2 + 777) * 16 + 9, 77);
        let (vectors, rest) = d.as_chunks::<16>();
        for (k, piece) in [1usize, 2, 15, 300, 301, 360, 4095, 4096, 4097, 9000]
            .into_iter()
            .enumerate()
        {
            for start in [0u32, crc32_ref(0, b"IDAT")] {
                let mut fold = Fold::new(!start);
                let mut left = vectors;
                let mut size = piece;
                while !left.is_empty() {
                    let n = size.min(left.len());
                    fold.add(&left[..n]);
                    left = &left[n..];
                    // Uneven pieces: alternate the size with a smaller one.
                    size = if size == piece { piece / 3 + 1 } else { piece };
                }
                assert_eq!(fold.fed(), vectors.len());
                assert_eq!(
                    !crc_finish(&fold, rest),
                    crc32_ref(start, &d),
                    "piece {piece} ({k}), start {start:x}"
                );
            }
        }
        // Exactly the fold's history, and one more.
        for n in [FOLD_SPAN, FOLD_SPAN + 1] {
            let mut fold = Fold::new(!0);
            fold.add(&vectors[..n]);
            assert_eq!(!crc_finish(&fold, &[]), crc32_ref(0, &d[..n * 16]), "{n}");
        }
    }

    #[test]
    fn adler32_known_vectors() {
        assert_eq!(adler32(1, b""), 1);
        assert_eq!(adler32(1, b"abc"), 0x024D_0127);
        assert_eq!(adler32(1, b"Wikipedia"), 0x11E6_0398);
        assert_eq!(adler32_ref(1, b"Wikipedia"), 0x11E6_0398, "the reference");
    }

    #[test]
    fn adler32_matches_the_scalar_reference() {
        for (k, n) in lengths().into_iter().enumerate() {
            let d = random_bytes(n, k as u64 + 101);
            assert_eq!(adler32(1, &d), adler32_ref(1, &d), "length {n}");
            let start = adler32_ref(1, b"some earlier block");
            assert_eq!(
                adler32(start, &d),
                adler32_ref(start, &d),
                "length {n} continued"
            );
        }
        // The largest sums: every byte 255, over several 5552-byte blocks.
        let d = vec![0xFF; 5552 * 3 + 17];
        assert_eq!(adler32(1, &d), adler32_ref(1, &d));
        assert_eq!(adler32(0xFFF0_FFF0, &d), adler32_ref(0xFFF0_FFF0, &d));
    }

    /// Premultiplied RGBA test pixels: opaque, or (with `alpha`) every fourth pixel partly
    /// transparent and every ninth fully transparent.
    fn pixels(w: usize, h: usize, alpha: bool, seed: u64) -> Vec<u8> {
        let mut px = random_bytes(w * h * 4, seed);
        for (i, p) in px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            p[3] = if !alpha || i % 4 != 0 {
                255
            } else if i % 9 == 0 {
                0
            } else {
                p[3] | 1
            };
            let a = p[3];
            for c in &mut p[..3] {
                *c = (*c).min(a);
            }
        }
        px
    }

    /// What the PNG must hold: RGB, or straight RGBA.
    fn expected(rgba: &[u8], alpha: bool) -> Vec<u8> {
        let mut out = Vec::new();
        for p in rgba.as_chunks::<4>().0 {
            if alpha {
                out.extend_from_slice(&straight(p));
            } else {
                out.extend_from_slice(&p[..3]);
            }
        }
        out
    }

    fn decode(png: &[u8]) -> (png::ColorType, u32, u32, Vec<u8>) {
        let mut dec = png::Decoder::new(std::io::Cursor::new(png));
        dec.set_limits(png::Limits { bytes: 1 << 30 });
        let mut r = dec.read_info().expect("png header");
        let mut buf = vec![0; r.output_buffer_size().expect("size")];
        let info = r.next_frame(&mut buf).expect("png frame");
        buf.truncate(info.buffer_size());
        (info.color_type, info.width, info.height, buf)
    }

    /// The chunks of a PNG: (type, data), each CRC checked against the reference.
    fn chunks(png: &[u8]) -> Vec<([u8; 4], &[u8])> {
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let mut out = Vec::new();
        let mut at = 8;
        while at < png.len() {
            let len = u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
            let ty: [u8; 4] = png[at + 4..at + 8].try_into().unwrap();
            let crc = u32::from_be_bytes(png[at + 8 + len..at + 12 + len].try_into().unwrap());
            assert_eq!(crc, crc32_ref(0, &png[at + 4..at + 8 + len]), "chunk CRC");
            out.push((ty, &png[at + 8..at + 8 + len]));
            at += 12 + len;
        }
        out
    }

    /// The stored blocks' payload lengths, checking the zlib framing and the Adler-32.
    fn stored_blocks(z: &[u8]) -> Vec<usize> {
        assert_eq!(&z[..2], &[0x78, 0x01]);
        let mut at = 2;
        let mut lens = Vec::new();
        let mut adler = 1;
        loop {
            let last = z[at] & 1 == 1;
            assert_eq!(z[at] & 0b110, 0, "stored block type");
            let len = usize::from(u16::from_le_bytes([z[at + 1], z[at + 2]]));
            let nlen = u16::from_le_bytes([z[at + 3], z[at + 4]]);
            assert_eq!(nlen, !(len as u16));
            adler = adler32_ref(adler, &z[at + 5..at + 5 + len]);
            lens.push(len);
            at += 5 + len;
            if last {
                break;
            }
        }
        assert_eq!(z.len(), at + 4, "only the Adler-32 after the last block");
        assert_eq!(u32::from_be_bytes(z[at..].try_into().unwrap()), adler);
        lens
    }

    fn check_speed(w: usize, h: usize, alpha: bool) {
        let rgba = pixels(w, h, alpha, (w * 31 + h) as u64);
        let png = speed_png(&rgba, w, h, alpha);
        let (ct, dw, dh, data) = decode(&png);
        let want_ct = if alpha {
            png::ColorType::Rgba
        } else {
            png::ColorType::Rgb
        };
        assert_eq!((ct, dw as usize, dh as usize), (want_ct, w, h), "{w}x{h}");
        assert!(
            data == expected(&rgba, alpha),
            "{w}x{h} alpha {alpha}: pixels"
        );

        let ch = chunks(&png);
        let types: Vec<&[u8; 4]> = ch.iter().map(|c| &c.0).collect();
        assert_eq!(types, [b"IHDR", b"IDAT", b"IEND"]);
        let row = 1 + w * if alpha { 4 } else { 3 };
        let lens = stored_blocks(ch[1].1);
        assert_eq!(lens.iter().sum::<usize>(), row * h);
        if row <= 65535 {
            // Whole rows per block, as many as fit.
            let per = 65535 / row;
            for (i, &len) in lens.iter().enumerate() {
                assert_eq!(len % row, 0, "block {i} holds whole rows");
                if i + 1 < lens.len() {
                    assert_eq!(len, per * row, "block {i} is full");
                }
            }
        }
    }

    #[test]
    fn speed_png_round_trips_small_and_odd_sizes() {
        for alpha in [false, true] {
            for (w, h) in [
                (1, 1),
                (1, 7),
                (3, 1),
                (7, 3),
                (333, 5),
                (1001, 70),
                (21845, 1),
            ] {
                check_speed(w, h, alpha);
            }
        }
    }

    #[test]
    fn speed_png_round_trips_1080p_and_4k() {
        for alpha in [false, true] {
            for (w, h) in [(1920, 1080), (3840, 2160)] {
                check_speed(w, h, alpha);
            }
        }
    }

    #[test]
    fn speed_png_1080p_rgb_layout() {
        let png = speed_png(&pixels(1920, 1080, false, 5), 1920, 1080, false);
        // Signature 8, IHDR 25, IDAT 12 + 2 + 99 blocks of 11 rows (5 header bytes each) + 4,
        // IEND 12: the research's 6,222,438 bytes.
        assert_eq!(png.len(), 6_222_438);
        assert_eq!(stored_blocks(chunks(&png)[1].1).len(), 99);
    }

    #[test]
    fn speed_png_rows_longer_than_a_stored_block() {
        // 1 + 3 * 21845 = 65536 bytes: one more than a stored block holds. Rows then span
        // blocks, which must still be valid. Past the public size limit, so the writer is
        // called directly.
        for (w, h, alpha) in [(21845, 3, false), (22000, 2, false), (17000, 3, true)] {
            check_speed(w, h, alpha);
        }
    }

    /// Decodes a "small" PNG and checks it holds `rgba`'s pixels, as one IDAT of a zlib stream.
    fn check_small(rgba: &[u8], w: usize, h: usize, alpha: bool) -> Vec<u8> {
        let png = encode_png(rgba, w as u32, h as u32, alpha, EncodeMode::Small).unwrap();
        let (ct, dw, dh, data) = decode(&png);
        let want_ct = if alpha {
            png::ColorType::Rgba
        } else {
            png::ColorType::Rgb
        };
        assert_eq!((ct, dw as usize, dh as usize), (want_ct, w, h), "{w}x{h}");
        assert!(
            data == expected(rgba, alpha),
            "{w}x{h} alpha {alpha}: pixels"
        );
        let ch = chunks(&png);
        let types: Vec<&[u8; 4]> = ch.iter().map(|c| &c.0).collect();
        assert_eq!(types, [b"IHDR", b"IDAT", b"IEND"]);
        png
    }

    #[test]
    fn small_png_round_trips_small_and_odd_sizes() {
        for alpha in [false, true] {
            for (w, h) in [
                (1, 1),
                (1, 7),
                (3, 1),
                (7, 3),
                (333, 5),
                (1001, 70),
                (8192, 2),
            ] {
                let rgba = pixels(w, h, alpha, (w * 17 + h) as u64);
                check_small(&rgba, w, h, alpha);
            }
        }
    }

    /// An image with flat areas, gradients in both directions, repeats and noise, so every
    /// filter type and both block kinds are used.
    fn mixed(w: usize, h: usize, alpha: bool) -> Vec<u8> {
        let noise = random_bytes(w * h * 4, 77);
        let mut px = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                let n = &noise[i..i + 4];
                let p: [u8; 4] = match (x * 5 / w, y * 3 / h) {
                    (0, _) => [40, 90, 200, 255],
                    (1, _) => [(x * 3) as u8, (y * 2) as u8, (x + y) as u8, 255],
                    (2, 0) => [n[0], n[1], n[2], n[3]],
                    (2, _) => [(y * 7) as u8, 30, (y * 3) as u8, 255],
                    (3, _) => [((x / 4 + y / 4) % 2 * 200) as u8, 60, 60, 255],
                    _ => [n[0] / 8 + 100, n[1] / 8 + 50, n[2] / 8, (x % 256) as u8],
                };
                let a = if alpha { p[3] } else { 255 };
                px[i..i + 4].copy_from_slice(&[p[0].min(a), p[1].min(a), p[2].min(a), a]);
            }
        }
        px
    }

    #[test]
    fn small_png_round_trips_mixed_content_at_1080p() {
        for alpha in [false, true] {
            let rgba = mixed(1920, 1080, alpha);
            let png = check_small(&rgba, 1920, 1080, alpha);
            let speed = speed_png(&rgba, 1920, 1080, alpha);
            assert!(
                png.len() < speed.len() / 2,
                "{} vs {}",
                png.len(),
                speed.len()
            );
        }
    }

    #[test]
    fn small_png_of_noise_is_no_larger_than_stored() {
        for alpha in [false, true] {
            let rgba = pixels(640, 360, alpha, 4);
            let png = check_small(&rgba, 640, 360, alpha);
            let speed = speed_png(&rgba, 640, 360, alpha);
            // Stored blocks, 5 bytes each per at most 65535 bytes, more of them than "speed"
            // has because blocks need not end on a row.
            assert!(
                png.len() <= speed.len() + 5 * 20,
                "{} vs {}",
                png.len(),
                speed.len()
            );
        }
    }

    /// PNG's unfiltering (PNG 9.2), byte by byte from the specification's definitions.
    fn unfilter_ref(ty: u8, f: &[u8], prev: &[u8], bpp: usize) -> Vec<u8> {
        let mut out = vec![0u8; f.len()];
        for i in 0..f.len() {
            let a = if i >= bpp { i32::from(out[i - bpp]) } else { 0 };
            let b = i32::from(prev[i]);
            let c = if i >= bpp {
                i32::from(prev[i - bpp])
            } else {
                0
            };
            let p = match ty {
                0 => 0,
                1 => a,
                2 => b,
                3 => (a + b) / 2,
                _ => {
                    let q = a + b - c;
                    let (pa, pb, pc) = ((q - a).abs(), (q - b).abs(), (q - c).abs());
                    if pa <= pb && pa <= pc {
                        a
                    } else if pb <= pc {
                        b
                    } else {
                        c
                    }
                }
            };
            out[i] = (i32::from(f[i]) + p) as u8;
        }
        out
    }

    #[test]
    fn every_filter_type_inverts() {
        for bpp in [3, 4] {
            for n in [1, 2, 37] {
                for seed in 0..20 {
                    let mut cur = random_bytes(n * bpp, seed * 2 + 1);
                    let prev = random_bytes(n * bpp, seed * 2 + 2);
                    if seed % 4 == 1 {
                        // Small differences, where Paeth's three cases all occur.
                        for (x, &p) in cur.iter_mut().zip(&prev) {
                            *x = p.wrapping_add(*x % 5);
                        }
                    }
                    for ty in 0..=4u8 {
                        let mut f = vec![0u8; n * bpp];
                        apply_filter(ty, &mut f, &cur, &prev, bpp);
                        assert_eq!(unfilter_ref(ty, &f, &prev, bpp), cur, "type {ty} bpp {bpp}");
                    }
                    // The chosen type's output is that type's.
                    let mut f = vec![0u8; n * bpp];
                    let ty = filter_row(&mut f, &cur, &prev, bpp);
                    assert_eq!(unfilter_ref(ty, &f, &prev, bpp), cur);
                }
            }
        }
    }

    #[test]
    fn small_png_filter_choice_follows_the_content() {
        let rgba = mixed(1920, 1080, false);
        let raw = filtered(&rgba, 1920, 1080, false);
        let row = 1 + 1920 * 3;
        let mut seen = [0usize; 5];
        for r in raw.chunks_exact(row) {
            seen[usize::from(r[0])] += 1;
        }
        // Rows of different content pick different types (Average wins none here; every type
        // is checked to invert in `every_filter_type_inverts`).
        assert_eq!(seen[0], 0, "{seen:?}");
        assert!(seen.iter().filter(|&&n| n > 0).count() >= 3, "{seen:?}");
    }

    #[test]
    fn encode_png_speed_uses_the_owned_writer() {
        let rgba = pixels(64, 48, false, 9);
        let png = encode_png(&rgba, 64, 48, false, EncodeMode::Speed).unwrap();
        assert_eq!(png, speed_png(&rgba, 64, 48, false));
    }
}
