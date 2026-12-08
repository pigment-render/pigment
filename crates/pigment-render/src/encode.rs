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
//! fast compressor's output, which expands incompressible data. "small" uses the `png` crate.

use crate::cmd::MAX_SIZE;
use crate::profile::{self, Stage};
use crate::simd::checksum::{self, FOLD_SPAN};
use png::{BitDepth, ColorType, Compression, Encoder};
use tiny_skia::PremultipliedColorU8;

/// Why a buffer could not be encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EncodeError {
    /// Width or height is 0 or above the canvas limit.
    Size,
    /// The buffer is not `w * h * 4` bytes.
    Length,
    /// The PNG writer failed.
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
    /// `png` crate `Compression::Fast`: adaptive filtering plus fdeflate. Smaller files.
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
        EncodeMode::Small => small_png(rgba, w, h, alpha)?,
        EncodeMode::Speed => speed_png(rgba, w as usize, h as usize, alpha),
    })
}

/// The "small" PNG: the `png` crate with `Compression::Fast` (adaptive filtering, fdeflate).
fn small_png(rgba: &[u8], w: u32, h: u32, alpha: bool) -> Result<Vec<u8>, EncodeError> {
    let px = w as usize * h as usize;
    let channels = if alpha { 4 } else { 3 };
    let mut out = Vec::with_capacity(px * channels / 2 + 64);
    let mut enc = Encoder::new(&mut out, w, h);
    enc.set_color(if alpha {
        ColorType::Rgba
    } else {
        ColorType::Rgb
    });
    enc.set_depth(BitDepth::Eight);
    enc.set_compression(Compression::Fast);
    let mut data = Vec::with_capacity(px * channels);
    for p in rgba.as_chunks::<4>().0 {
        if alpha {
            data.extend_from_slice(&straight(p));
        } else {
            data.extend_from_slice(&p[..3]);
        }
    }
    let mut wr = enc.write_header().map_err(|_| EncodeError::Png)?;
    wr.write_image_data(&data).map_err(|_| EncodeError::Png)?;
    wr.finish().map_err(|_| EncodeError::Png)?;
    Ok(out)
}

/// A premultiplied pixel as straight RGBA, with tiny-skia's demultiply (as resvg writes PNGs).
#[inline(always)]
fn straight(p: &[u8; 4]) -> [u8; 4] {
    let a = p[3];
    if a == 255 {
        return *p;
    }
    // Channels above alpha are not valid premultiplied colour; clamp them to alpha first.
    let c = PremultipliedColorU8::from_rgba(p[0].min(a), p[1].min(a), p[2].min(a), a)
        .expect("channels clamped to alpha")
        .demultiply();
    [c.red(), c.green(), c.blue(), a]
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

    #[test]
    fn encode_png_speed_uses_the_owned_writer() {
        let rgba = pixels(64, 48, false, 9);
        let png = encode_png(&rgba, 64, 48, false, EncodeMode::Speed).unwrap();
        assert_eq!(png, speed_png(&rgba, 64, 48, false));
    }
}
