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
use crate::simd::checksum::{self, FOLD_SPAN};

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
/// made): each row goes straight to its place in the stored block that holds it, and a block is
/// summed (Adler-32) when its last row is in, while it is in cache. The layout is fixed by the
/// size alone, so the output buffer is allocated once, whole.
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
    /// Start of the zlib stream, and its length.
    z0: usize,
    zlen: usize,
    /// Where the next byte goes.
    at: usize,
    /// Rows written, and rows written in the current block and its first payload byte.
    y: usize,
    in_block: usize,
    block_at: usize,
    block: usize,
    s1: u32,
    s2: u32,
    /// Rows longer than a stored block: kept as RGBA and written at the end.
    long: Vec<u8>,
}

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
        let mut out = vec![0u8; 8 + 25 + 12 + zlen + 12];

        out[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        let mut ihdr = [0u8; 13];
        ihdr[..4].copy_from_slice(&(w as u32).to_be_bytes());
        ihdr[4..8].copy_from_slice(&(h as u32).to_be_bytes());
        ihdr[8] = 8; // bit depth
        ihdr[9] = if alpha { 6 } else { 2 }; // RGBA or RGB; compression, filter, interlace 0
        put_chunk(&mut out[8..33], b"IHDR", &ihdr);

        let z0 = 33 + 8;
        out[33..37].copy_from_slice(&(zlen as u32).to_be_bytes());
        out[37..41].copy_from_slice(b"IDAT");
        out[z0..z0 + 2].copy_from_slice(&[0x78, 0x01]);
        SpeedPng {
            out,
            w,
            h,
            alpha,
            row,
            per,
            blocks,
            z0,
            zlen,
            at: z0 + 2,
            y: 0,
            in_block: 0,
            block_at: 0,
            block: 0,
            s1: 1,
            s2: 0,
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
            let hdr = stored_header(last, rows * self.row);
            self.out[self.at..self.at + 5].copy_from_slice(&hdr);
            self.at += 5;
            self.block_at = self.at;
        }
        let dst = &mut self.out[self.at..self.at + self.row];
        dst[0] = 0; // filter type None
        put_row(&mut dst[1..], &rgba[..self.w * 4], self.alpha);
        self.at += self.row;
        self.y += 1;
        self.in_block += 1;
        if self.in_block == self.per || self.y == self.h {
            let _a = profile::span(Stage::Adler);
            checksum::adler(
                &mut self.s1,
                &mut self.s2,
                &self.out[self.block_at..self.at],
            );
            self.in_block = 0;
            self.block += 1;
        }
    }

    /// The PNG, once every row is in.
    pub(crate) fn finish(mut self) -> Vec<u8> {
        let _p = profile::span(Stage::Encode);
        if self.per == 0 {
            self.long_rows();
        }
        let (z0, zlen, at) = (self.z0, self.zlen, self.at);
        let out = &mut self.out;
        out[at..at + 4].copy_from_slice(&((self.s2 << 16) | self.s1).to_be_bytes());
        let crc_span = profile::span(Stage::Crc);
        let crc = crc32(crc32(0, b"IDAT"), &out[z0..z0 + zlen]);
        drop(crc_span);
        out[z0 + zlen..z0 + zlen + 4].copy_from_slice(&crc.to_be_bytes());
        let end = out.len() - 12;
        put_chunk(&mut out[end..], b"IEND", &[]);
        self.out
    }

    /// Rows longer than a stored block run across 65535-byte blocks.
    fn long_rows(&mut self) {
        let raw = self.row * self.h;
        let mut line = vec![0u8; self.row];
        let (mut written, mut left) = (0usize, 0usize);
        let (mut at, mut s1, mut s2) = (self.at, self.s1, self.s2);
        for src in self.long.chunks_exact(self.w * 4) {
            put_row(&mut line[1..], src, self.alpha);
            let mut rest = &line[..];
            while !rest.is_empty() {
                if left == 0 {
                    left = (raw - written).min(STORED_MAX);
                    let hdr = stored_header(written + left == raw, left);
                    self.out[at..at + 5].copy_from_slice(&hdr);
                    at += 5;
                }
                let n = left.min(rest.len());
                self.out[at..at + n].copy_from_slice(&rest[..n]);
                checksum::adler(&mut s1, &mut s2, &rest[..n]);
                (at, left, written, rest) = (at + n, left - n, written + n, &rest[n..]);
            }
        }
        (self.at, self.s1, self.s2) = (at, s1, s2);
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
/// chunks use it. Folds (`crate::simd::checksum::fold`) when `data` is longer than its history.
pub fn crc32(crc: u32, data: &[u8]) -> u32 {
    let reg = !crc;
    if data.len() / 16 <= FOLD_SPAN + 1 {
        return !crc_bytes(reg, data);
    }
    let mut tail = [[0u8; 16]; FOLD_SPAN];
    checksum::fold(data, reg, &mut tail);
    let whole = data.len() / 16 * 16;
    !crc_bytes(crc_bytes(0, tail.as_flattened()), &data[whole..])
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

// ---------- Strips (Task 11 round 23): one PNG made from rows encoded apart ----------
//
// A strip is rows `y0..y1` of a `width` x `height` image, encoded on its own (in another Worker
// invocation, say) as the part of the PNG's zlib stream that holds those rows: their PNG
// scanlines (filter byte and pixels) as deflate blocks, none of them final, ending on a byte
// boundary, plus the scanlines' Adler-32 and length and the blocks' CRC-32. [`stitch_png`] puts
// strips together, in order, into one PNG without touching their blocks: the zlib header, every
// strip's blocks, a final empty stored block, the Adler-32 of the whole (`adler32_combine` of the
// strips'), in one IDAT whose CRC-32 is the strips' combined (`crc32_combine`); IHDR and IEND
// around it.
//
// "speed" strips hold stored blocks of whole rows (filter type 0), as the "speed" PNG does.
// "small" strips filter each row as the "small" PNG does (the row above the strip's first is
// part of the strip's input, so its filter types and bytes are the whole image's), then compress
// with `crate::deflate`, whose matches never reach back past the strip's start.
//
// The strip format (all little-endian `u32`s after the magic): `PGS1`, width, height, y0, y1,
// flags (bit 0 alpha, bit 1 "small"), scanline bytes, their Adler-32, the blocks' CRC-32
// (`crc32(0, blocks)`), the blocks' length; then the blocks.

/// The first four bytes of a strip.
pub const STRIP_MAGIC: [u8; 4] = *b"PGS1";
/// A strip's header length; its deflate blocks follow.
pub const STRIP_HEADER: usize = 40;

/// What a strip's header says (see the strip format above).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StripInfo {
    pub width: u32,
    pub height: u32,
    pub y0: u32,
    pub y1: u32,
    pub alpha: bool,
    pub small: bool,
    /// Scanline bytes (filter bytes included) the blocks inflate to.
    pub raw_len: u32,
    /// Adler-32 of those scanlines (from 1).
    pub adler: u32,
    /// CRC-32 of the blocks (from 0).
    pub crc: u32,
    /// The blocks' length.
    pub body_len: u32,
}

/// Why strips could not be made or stitched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum StripError {
    /// Width or height outside `1..=MAX_SIZE`, or rows not `y0 < y1 <= height`.
    Rows,
    /// The pixels are not `width * (y1 - y0) * 4` bytes (or the row above is not one row).
    Length,
    /// A strip is cut short, has a bad magic, or its header does not match its blocks.
    Format,
    /// The strips are not one image's: sizes, alpha or mode differ, or their rows do not run
    /// from 0 to the height in order with no gap or overlap.
    Mismatch,
    /// No strips.
    Empty,
    /// The stitched IDAT would be longer than a PNG chunk may be (2^31 - 1 bytes).
    TooLarge,
}

impl std::fmt::Display for StripError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            StripError::Rows => {
                "strip: width and height must each be 1 to 8192, and rows 0 <= y0 < y1 <= height"
            }
            StripError::Length => "strip: rgba is not width * (y1 - y0) * 4 bytes",
            StripError::Format => "strip: not a Pigment strip, or cut short",
            StripError::Mismatch => {
                "strips: not one image (sizes, alpha or mode differ, or rows are not 0..height in order)"
            }
            StripError::Empty => "strips: none given",
            StripError::TooLarge => "strips: the stitched IDAT would pass the PNG chunk limit (2^31 - 1 bytes)",
        })
    }
}

impl std::error::Error for StripError {}

/// Checks a strip's sizes and rows.
fn strip_rows(width: u32, height: u32, y0: u32, y1: u32) -> Result<(), StripError> {
    let size = |v: u32| (1..=MAX_SIZE).contains(&v);
    if size(width) && size(height) && y0 < y1 && y1 <= height {
        Ok(())
    } else {
        Err(StripError::Rows)
    }
}

/// A strip's header with every field but the last three sums and lengths filled in.
fn strip_header(info: &StripInfo) -> [u8; STRIP_HEADER] {
    let mut h = [0u8; STRIP_HEADER];
    h[..4].copy_from_slice(&STRIP_MAGIC);
    let flags = u32::from(info.alpha) | (u32::from(info.small) << 1);
    let words = [
        info.width,
        info.height,
        info.y0,
        info.y1,
        flags,
        info.raw_len,
        info.adler,
        info.crc,
        info.body_len,
    ];
    for (i, v) in words.iter().enumerate() {
        h[4 + 4 * i..8 + 4 * i].copy_from_slice(&v.to_le_bytes());
    }
    h
}

/// Reads a strip's header (its first [`STRIP_HEADER`] bytes; the blocks need not follow) and
/// checks its fields: the sizes and rows, the flags, and the scanline length they imply.
pub fn strip_head(head: &[u8]) -> Result<StripInfo, StripError> {
    let Some(h) = head.get(..STRIP_HEADER).filter(|h| h[..4] == STRIP_MAGIC) else {
        return Err(StripError::Format);
    };
    let word =
        |i: usize| u32::from_le_bytes([h[4 + 4 * i], h[5 + 4 * i], h[6 + 4 * i], h[7 + 4 * i]]);
    let flags = word(4);
    let info = StripInfo {
        width: word(0),
        height: word(1),
        y0: word(2),
        y1: word(3),
        alpha: flags & 1 != 0,
        small: flags & 2 != 0,
        raw_len: word(5),
        adler: word(6),
        crc: word(7),
        body_len: word(8),
    };
    strip_rows(info.width, info.height, info.y0, info.y1).map_err(|_| StripError::Format)?;
    let ch = if info.alpha { 4 } else { 3 };
    let raw = (1 + u64::from(info.width) * ch) * u64::from(info.y1 - info.y0);
    if flags > 3 || u64::from(info.raw_len) != raw {
        return Err(StripError::Format);
    }
    Ok(info)
}

/// Reads a whole strip's header ([`strip_head`]) and checks its blocks' length against the bytes
/// after it.
pub fn strip_info(strip: &[u8]) -> Result<StripInfo, StripError> {
    let info = strip_head(strip)?;
    if strip.len() - STRIP_HEADER != info.body_len as usize {
        return Err(StripError::Format);
    }
    Ok(info)
}

/// A "speed" strip written row by row (`crate::render::render_png_strip` passes each final row
/// as it is made): stored blocks of whole rows, none final, straight into the strip, each summed
/// (Adler-32) as it is completed. The layout is fixed by the size alone, so the output is
/// allocated once, whole.
pub(crate) struct SpeedStrip {
    out: Vec<u8>,
    info: StripInfo,
    w: usize,
    rows: usize,
    /// Bytes per PNG row (filter byte included), and whole rows per stored block (0: a row is
    /// longer than a block).
    row: usize,
    per: usize,
    at: usize,
    y: usize,
    in_block: usize,
    block_at: usize,
    s1: u32,
    s2: u32,
    /// Rows longer than a stored block: kept as RGBA and written at the end.
    long: Vec<u8>,
}

impl SpeedStrip {
    /// Rows `y0..y1` of a `width` x `height` image. The caller has checked the rows.
    pub(crate) fn new(width: u32, height: u32, (y0, y1): (u32, u32), alpha: bool) -> SpeedStrip {
        let _p = profile::span(Stage::Encode);
        let (w, rows) = (width as usize, (y1 - y0) as usize);
        let ch = if alpha { 4 } else { 3 };
        let row = 1 + w * ch;
        let raw = row * rows;
        let per = STORED_MAX / row;
        let block = if per > 0 { per * row } else { STORED_MAX };
        let body = raw + 5 * raw.div_ceil(block);
        let info = StripInfo {
            width,
            height,
            y0,
            y1,
            alpha,
            small: false,
            raw_len: raw as u32,
            adler: 1,
            crc: 0,
            body_len: body as u32,
        };
        SpeedStrip {
            out: vec![0u8; STRIP_HEADER + body],
            info,
            w,
            rows,
            row,
            per,
            at: STRIP_HEADER,
            y: 0,
            in_block: 0,
            block_at: 0,
            s1: 1,
            s2: 0,
            long: Vec::new(),
        }
    }

    /// Bytes per input row (premultiplied RGBA).
    pub(crate) fn src_row(&self) -> usize {
        self.w * 4
    }

    /// The next row, `width` premultiplied RGBA pixels.
    pub(crate) fn row(&mut self, rgba: &[u8]) {
        let _p = profile::span(Stage::Encode);
        if self.y >= self.rows {
            return;
        }
        if self.per == 0 {
            self.long.extend_from_slice(&rgba[..self.w * 4]);
            self.y += 1;
            return;
        }
        if self.in_block == 0 {
            let n = self.per.min(self.rows - self.y);
            let hdr = stored_header(false, n * self.row);
            self.out[self.at..self.at + 5].copy_from_slice(&hdr);
            self.at += 5;
            self.block_at = self.at;
        }
        let dst = &mut self.out[self.at..self.at + self.row];
        dst[0] = 0; // filter type None
        put_row(&mut dst[1..], &rgba[..self.w * 4], self.info.alpha);
        self.at += self.row;
        self.y += 1;
        self.in_block += 1;
        if self.in_block == self.per || self.y == self.rows {
            let _a = profile::span(Stage::Adler);
            let block = &self.out[self.block_at..self.at];
            checksum::adler(&mut self.s1, &mut self.s2, block);
            self.in_block = 0;
        }
    }

    /// The strip, once every row is in.
    ///
    /// # Errors
    /// [`StripError::Length`] when fewer rows than the strip's came in.
    pub(crate) fn finish(mut self) -> Result<Vec<u8>, StripError> {
        let _p = profile::span(Stage::Encode);
        if self.y != self.rows {
            return Err(StripError::Length);
        }
        if self.per == 0 {
            self.long_rows();
        }
        self.info.adler = (self.s2 << 16) | self.s1;
        let crc_span = profile::span(Stage::Crc);
        self.info.crc = crc32(0, &self.out[STRIP_HEADER..]);
        drop(crc_span);
        self.out[..STRIP_HEADER].copy_from_slice(&strip_header(&self.info));
        Ok(self.out)
    }

    /// Rows longer than a stored block run across 65535-byte blocks, none final.
    fn long_rows(&mut self) {
        let raw = self.row * self.rows;
        let mut line = vec![0u8; self.row];
        let (mut written, mut left) = (0usize, 0usize);
        let (mut at, mut s1, mut s2) = (self.at, self.s1, self.s2);
        for src in self.long.chunks_exact(self.w * 4) {
            put_row(&mut line[1..], src, self.info.alpha);
            let mut rest = &line[..];
            while !rest.is_empty() {
                if left == 0 {
                    left = (raw - written).min(STORED_MAX);
                    self.out[at..at + 5].copy_from_slice(&stored_header(false, left));
                    at += 5;
                }
                let n = left.min(rest.len());
                self.out[at..at + n].copy_from_slice(&rest[..n]);
                checksum::adler(&mut s1, &mut s2, &rest[..n]);
                (at, left, written, rest) = (at + n, left - n, written + n, &rest[n..]);
            }
        }
        (self.at, self.s1, self.s2) = (at, s1, s2);
    }
}

/// Encodes rows `y0..y1` of a `width` x `height` premultiplied RGBA image (`rgba`, those rows
/// only) as a strip (see the strip format above). `above` is row `y0 - 1` (premultiplied RGBA,
/// one row), which a "small" strip filters its first row against, as the whole image's
/// encoder does; `None` (or `y0 == 0`) means none, and a "small" strip after row 0 then needs it:
/// it is [`StripError::Length`] without it. "speed" strips ignore it.
///
/// # Errors
/// [`StripError::Rows`] for a size or rows out of range, [`StripError::Length`] for pixels of the
/// wrong length.
pub fn encode_strip(
    rgba: &[u8],
    above: Option<&[u8]>,
    width: u32,
    height: u32,
    (y0, y1): (u32, u32),
    alpha: bool,
    mode: EncodeMode,
) -> Result<Vec<u8>, StripError> {
    strip_rows(width, height, y0, y1)?;
    let stride = width as usize * 4;
    if rgba.len() != stride * (y1 - y0) as usize {
        return Err(StripError::Length);
    }
    match mode {
        EncodeMode::Speed => {
            let mut s = SpeedStrip::new(width, height, (y0, y1), alpha);
            for r in rgba.chunks_exact(stride) {
                s.row(r);
            }
            s.finish()
        }
        EncodeMode::Small => {
            let above = match (y0, above) {
                (0, _) => None,
                (_, Some(a)) if a.len() == stride => Some(a),
                _ => return Err(StripError::Length),
            };
            Ok(small_strip(rgba, above, width, height, (y0, y1), alpha))
        }
    }
}

/// A "small" strip: the rows filtered as [`filtered`] filters them (after the row `above`), then
/// compressed with `crate::deflate`, every block non-final, ending on a byte boundary.
fn small_strip(
    rgba: &[u8],
    above: Option<&[u8]>,
    width: u32,
    height: u32,
    (y0, y1): (u32, u32),
    alpha: bool,
) -> Vec<u8> {
    let _p = profile::span(Stage::Encode);
    let w = width as usize;
    let bpp = if alpha { 4 } else { 3 };
    let stride = w * bpp;
    let mut raw = vec![0u8; (stride + 1) * (y1 - y0) as usize];
    let (mut prev, mut cur) = (vec![0u8; stride], vec![0u8; stride]);
    if let Some(a) = above {
        put_row(&mut prev, a, alpha);
    }
    for (src, dst) in rgba
        .chunks_exact(w * 4)
        .zip(raw.chunks_exact_mut(stride + 1))
    {
        put_row(&mut cur, src, alpha);
        let (ty, out) = dst.split_first_mut().expect("a row has its filter byte");
        *ty = filter_row(out, &cur, &prev, bpp);
        std::mem::swap(&mut prev, &mut cur);
    }
    let mut out = vec![0u8; STRIP_HEADER];
    deflate::deflate_part(&raw, &mut out);
    let (mut s1, mut s2) = (1, 0);
    checksum::adler(&mut s1, &mut s2, &raw);
    let info = StripInfo {
        width,
        height,
        y0,
        y1,
        alpha,
        small: true,
        raw_len: raw.len() as u32,
        adler: (s2 << 16) | s1,
        crc: crc32(0, &out[STRIP_HEADER..]),
        body_len: (out.len() - STRIP_HEADER) as u32,
    };
    out[..STRIP_HEADER].copy_from_slice(&strip_header(&info));
    out
}

/// The PNG's bytes before and after the strips' blocks: signature, IHDR, the IDAT's length,
/// type and zlib header; then the final empty stored block, the Adler-32, the IDAT's CRC-32 and
/// IEND. The PNG is `head`, each strip's blocks in order, `tail`. Checks that the strips make
/// one image (see [`StripError::Mismatch`]).
///
/// # Errors
/// [`StripError::Empty`] for no strips, [`StripError::Format`] for a malformed one,
/// [`StripError::Mismatch`] for strips of different images or rows out of order.
pub fn stitch_parts(strips: &[StripInfo]) -> Result<(Vec<u8>, Vec<u8>), StripError> {
    let first = strips.first().ok_or(StripError::Empty)?;
    let (w, h, alpha, small) = (first.width, first.height, first.alpha, first.small);
    let mut next = 0;
    let mut body = 0u64;
    for s in strips {
        if (s.width, s.height, s.alpha, s.small) != (w, h, alpha, small) || s.y0 != next {
            return Err(StripError::Mismatch);
        }
        next = s.y1;
        body += u64::from(s.body_len);
    }
    if next != h {
        return Err(StripError::Mismatch);
    }
    // zlib header, the blocks, the final empty stored block, the Adler-32.
    const END: [u8; 5] = [1, 0, 0, 0xFF, 0xFF];
    let zlen = 2 + body + END.len() as u64 + 4;
    // One IDAT holds the whole stream (the strips' blocks are not copied, so it cannot be split
    // between them): PNG caps a chunk's length at 2^31 - 1.
    let zlen = u32::try_from(zlen)
        .ok()
        .filter(|&n| n <= i32::MAX as u32)
        .ok_or(StripError::TooLarge)?;
    let mut head = Vec::with_capacity(8 + 25 + 10);
    head.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = [0u8; 13];
    ihdr[..4].copy_from_slice(&w.to_be_bytes());
    ihdr[4..8].copy_from_slice(&h.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = if alpha { 6 } else { 2 }; // RGBA or RGB; compression, filter, interlace 0
    let mut chunk = [0u8; 25];
    put_chunk(&mut chunk, b"IHDR", &ihdr);
    head.extend_from_slice(&chunk);
    head.extend_from_slice(&zlen.to_be_bytes());
    head.extend_from_slice(b"IDAT");
    head.extend_from_slice(&[0x78, 0x01]);
    let mut crc = crc32(0, &head[head.len() - 6..]);
    let mut adler = 1;
    for s in strips {
        crc = crc32_combine(crc, s.crc, u64::from(s.body_len));
        adler = adler32_combine(adler, s.adler, u64::from(s.raw_len));
    }
    let mut tail = Vec::with_capacity(END.len() + 4 + 4 + 12);
    tail.extend_from_slice(&END);
    tail.extend_from_slice(&adler.to_be_bytes());
    crc = crc32(crc, &tail);
    tail.extend_from_slice(&crc.to_be_bytes());
    let mut end = [0u8; 12];
    put_chunk(&mut end, b"IEND", &[]);
    tail.extend_from_slice(&end);
    Ok((head, tail))
}

/// One PNG from strips (each in the strip format, in row order): [`stitch_parts`]' head, each
/// strip's blocks, its tail. The blocks are copied, not re-encoded.
///
/// # Errors
/// As [`stitch_parts`], after reading each strip ([`strip_info`]).
pub fn stitch_png(strips: &[&[u8]]) -> Result<Vec<u8>, StripError> {
    let infos = strips
        .iter()
        .map(|s| strip_info(s))
        .collect::<Result<Vec<_>, _>>()?;
    let (head, tail) = stitch_parts(&infos)?;
    let body: usize = infos.iter().map(|i| i.body_len as usize).sum();
    let mut out = Vec::with_capacity(head.len() + body + tail.len());
    out.extend_from_slice(&head);
    for s in strips {
        out.extend_from_slice(&s[STRIP_HEADER..]);
    }
    out.extend_from_slice(&tail);
    Ok(out)
}

/// `x^(2^k)` modulo the CRC-32 polynomial, for `k` in `0..32` (zlib's `x2n_table`).
const X2N: [u32; 32] = {
    let mut t = [0u32; 32];
    let mut p = 1u32 << 30; // x^1
    t[0] = p;
    let mut n = 1;
    while n < 32 {
        p = multmodp(p, p);
        t[n] = p;
        n += 1;
    }
    t
};

/// `a * b` modulo the CRC-32 polynomial (reflected bit order; zlib's `multmodp`).
const fn multmodp(a: u32, mut b: u32) -> u32 {
    let mut m = 1u32 << 31;
    let mut p = 0u32;
    loop {
        if a & m != 0 {
            p ^= b;
            if a & (m - 1) == 0 {
                break;
            }
        }
        m >>= 1;
        b = if b & 1 != 0 {
            (b >> 1) ^ 0xEDB8_8320
        } else {
            b >> 1
        };
    }
    p
}

/// zlib's `crc32_combine(crc1, crc2, len2)`: the CRC-32 of `A` then `B` from the CRC-32s of `A`
/// (`crc1`) and of `B` (`crc2`, `len2` bytes), each from 0.
pub fn crc32_combine(crc1: u32, crc2: u32, len2: u64) -> u32 {
    // x^(8 len2) mod P: bytes to bits, the powers of two picked from the table.
    let (mut n, mut k, mut p) = (len2, 3usize, 1u32 << 31);
    while n != 0 {
        if n & 1 != 0 {
            p = multmodp(X2N[k & 31], p);
        }
        n >>= 1;
        k += 1;
    }
    multmodp(p, crc1) ^ crc2
}

/// zlib's `adler32_combine(adler1, adler2, len2)`: the Adler-32 of `A` then `B` from the
/// Adler-32s of `A` (`adler1`) and of `B` (`adler2`, `len2` bytes), each from 1.
pub fn adler32_combine(adler1: u32, adler2: u32, len2: u64) -> u32 {
    let base = u64::from(checksum::ADLER_BASE);
    let rem = len2 % base;
    let a1 = u64::from(adler1 & 0xFFFF) % base;
    let b1 = u64::from(adler1 >> 16) % base;
    let a2 = u64::from(adler2 & 0xFFFF) % base;
    let b2 = u64::from(adler2 >> 16) % base;
    // A then B: s1 = a1 + a2 - 1, s2 = b1 + b2 + rem (a1 - 1) (mod base).
    let s1 = (a1 + a2 + base - 1) % base;
    let s2 = (b1 + b2 + rem * a1 % base + base - rem) % base;
    ((s2 << 16) | s1) as u32
}

#[cfg(test)]
mod tests {
    /// A speed strip finished before every row is in is an error, not a strip of short blocks;
    /// so is one given too many rows (they are ignored, and the strip is whole).
    #[test]
    fn speed_strip_needs_every_row() {
        let row = [7u8; 3 * 4];
        for per_wide in [3u32, 40_000] {
            let mut s = SpeedStrip::new(per_wide, 9, (2, 6), false);
            let r = vec![9u8; per_wide as usize * 4];
            for _ in 0..3 {
                s.row(&r);
            }
            assert_eq!(s.finish().unwrap_err(), StripError::Length, "{per_wide}");
        }
        let mut s = SpeedStrip::new(3, 9, (2, 6), false);
        for _ in 0..5 {
            s.row(&row);
        }
        assert!(strip_info(&s.finish().unwrap()).is_ok());
    }

    /// The IDAT length must fit a PNG chunk (2^31 - 1): strips adding up to more are an error.
    #[test]
    fn stitch_caps_the_idat_length() {
        let info = |y0, y1, body_len| StripInfo {
            width: 8192,
            height: 8192,
            y0,
            y1,
            alpha: true,
            small: false,
            raw_len: 0,
            adler: 1,
            crc: 0,
            body_len,
        };
        let max = i32::MAX as u32 - 2 - 5 - 4;
        assert!(stitch_parts(&[info(0, 4096, max / 2), info(4096, 8192, max - max / 2)]).is_ok());
        assert_eq!(
            stitch_parts(&[info(0, 4096, max / 2), info(4096, 8192, max - max / 2 + 1)]),
            Err(StripError::TooLarge)
        );
        assert_eq!(
            stitch_parts(&[info(0, 4096, u32::MAX), info(4096, 8192, u32::MAX)]),
            Err(StripError::TooLarge)
        );
    }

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
