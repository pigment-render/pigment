//! Pigment's own DEFLATE compressor (RFC 1951) in a zlib wrapper (RFC 1950), for the "small"
//! PNG (`crate::encode`), written for Pigment from the RFCs.
//!
//! It is built for filtered image rows, where most bytes are small residuals and the repeats
//! worth taking are runs of one value (flat areas, blank margins):
//! - **Matching:** runs only, as matches at distance 1 (the idea fdeflate, the `png` crate's
//!   compressor, uses for runs of zeros; the code here is our own). Eight bytes are compared
//!   with the eight before them at once, so noisy rows cost one step per five bytes. A run of
//!   4 or more equal bytes becomes its first byte (a literal, or the end of the run before) and
//!   a match of the rest.
//!
//!   General LZ77 matching (a hash table of earlier positions) was measured too: it shrinks
//!   the Seedwall nebula by a further quarter, whose grain repeats, but at 1080p it cost 6 to
//!   19 ms more natively, more than the `png` crate's whole encode (round 14 track Z report).
//! - **Blocks:** `BLOCK` input bytes each, with dynamic Huffman codes built from the block's
//!   own counts (Huffman's algorithm, then canonical codes, RFC 1951 3.2.2), or stored when
//!   that is smaller (noise does not compress).
//! - **Code lengths:** a code longer than its limit is avoided by halving the counts and
//!   building again, which always ends (equal counts give a balanced tree). Literal/length
//!   codes are held to 14 bits rather than deflate's 15, so four literals always fit in one
//!   56-bit write; that costs about 0.05% on the bench scenes. Every code has at least two
//!   symbols, so it is complete: zlib's inflate rejects incomplete codes.

use crate::simd::checksum;

/// Input bytes per block. Larger blocks pay the code tables less often; smaller ones follow the
/// image's statistics more closely.
const BLOCK: usize = 1 << 18;
/// Longest match (RFC 1951).
const MAX_MATCH: usize = 258;
/// Literal/length symbols (0 to 285).
const LITLEN: usize = 286;
/// The end-of-block symbol.
const EOB: usize = 256;
/// The longest literal/length code (deflate allows 15; see the module notes).
const LIT_LIMIT: u32 = 14;
/// The order in which the code length code's lengths are sent (RFC 1951 3.2.7).
const CLEN_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

/// The zlib stream (header, deflate blocks, Adler-32) of `data`, appended to `out`.
pub(crate) fn zlib(data: &[u8], out: &mut Vec<u8>) {
    // CMF: deflate with a 32 KiB window; FLG: no dictionary, "fastest" level, check bits.
    out.extend_from_slice(&[0x78, 0x01]);
    deflate(data, out);
    let (mut s1, mut s2) = (1, 0);
    let _a = crate::profile::span(crate::profile::Stage::Adler);
    checksum::adler(&mut s1, &mut s2, data);
    out.extend_from_slice(&((s2 << 16) | s1).to_be_bytes());
}

/// The raw deflate stream of `data`, appended to `out`.
pub(crate) fn deflate(data: &[u8], out: &mut Vec<u8>) {
    let mut runs = Vec::new();
    let mut bits = Bits::new(std::mem::take(out));
    let mut start = 0;
    loop {
        let end = (start + BLOCK).min(data.len());
        let last = end == data.len();
        let freq = find_runs(data, start, end, &mut runs);
        write_block(data, start, end, &runs, &freq, last, &mut bits);
        if last {
            break;
        }
        start = end;
    }
    *out = bits.finish();
}

/// `data` as deflate blocks none of which is final, ending on a byte boundary (an empty stored
/// block, zlib's sync flush), appended to `out`: a part of a stream that more blocks follow
/// (`crate::encode`'s strips). No match reaches back before `data`.
pub(crate) fn deflate_part(data: &[u8], out: &mut Vec<u8>) {
    let mut runs = Vec::new();
    let mut bits = Bits::new(std::mem::take(out));
    let mut start = 0;
    while start < data.len() {
        let end = (start + BLOCK).min(data.len());
        let freq = find_runs(data, start, end, &mut runs);
        write_block(data, start, end, &runs, &freq, false, &mut bits);
        start = end;
    }
    write_stored(&[], false, &mut bits);
    *out = bits.finish();
}

/// Symbol counts of one block: literal/length symbols, and runs (each one distance symbol).
struct Freq {
    lit: [u32; LITLEN],
    runs: u32,
}

/// Literals followed by a run: `lits` literal bytes, then `len` more copies of the byte before
/// (a match at distance 1; `len` 0 for the block's last literals).
#[derive(Clone, Copy)]
struct Run {
    lits: u32,
    len: u32,
}

/// Length symbol (257 to 285), extra bits and their value for a match length of 3 to 258
/// (RFC 1951 3.2.5).
#[inline(always)]
fn len_code(len: usize) -> (usize, u32, u32) {
    let x = (len - 3) as u32;
    if x < 8 {
        (257 + x as usize, 0, 0)
    } else if len == MAX_MATCH {
        (285, 0, 0)
    } else {
        // Lengths 11 to 257: four symbols per power of two, `l - 2` extra bits.
        let l = 31 - x.leading_zeros();
        let sym = 257 + 4 * (l as usize - 1) + ((x >> (l - 2)) & 3) as usize;
        (sym, l - 2, x & ((1 << (l - 2)) - 1))
    }
}

/// The 8 bytes at `i`, little-endian.
#[inline(always)]
fn load64(data: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(data[i..i + 8].try_into().expect("8 bytes"))
}

/// Flags (the high bit of byte k) where 4 bytes of `e` from byte k on are all zero, for k at
/// most 4. Exact per byte (no borrow from one byte into the next).
#[inline(always)]
fn zero_quads(e: u64) -> u64 {
    const LO: u64 = 0x7F7F_7F7F_7F7F_7F7F;
    let z = !(((e & LO) + LO) | e | LO);
    z & (z >> 8) & (z >> 16) & (z >> 24)
}

/// How many bytes from `i` on equal the byte before `i`, at most `max`.
#[inline(always)]
fn run_len(data: &[u8], i: usize, max: usize) -> usize {
    let v = u64::from(data[i - 1]) * 0x0101_0101_0101_0101;
    let mut n = 0;
    while n + 8 <= max {
        let d = load64(data, i + n) ^ v;
        if d != 0 {
            return n + (d.trailing_zeros() / 8) as usize;
        }
        n += 8;
    }
    while n < max && data[i + n] == data[i - 1] {
        n += 1;
    }
    n
}

/// Adds `bytes` to the literal counts, spread over four tables so that runs of one value do not
/// wait on each other's increments.
#[inline(always)]
fn count(tabs: &mut [[u32; 256]; 4], bytes: &[u8]) {
    let (quads, rest) = bytes.as_chunks::<4>();
    for q in quads {
        tabs[0][usize::from(q[0])] += 1;
        tabs[1][usize::from(q[1])] += 1;
        tabs[2][usize::from(q[2])] += 1;
        tabs[3][usize::from(q[3])] += 1;
    }
    for &b in rest {
        tabs[0][usize::from(b)] += 1;
    }
}

/// Splits `data[start..end]` into literals and runs (into `runs`) and counts their symbols. A
/// run continues the byte before it, which may be before `start`; runs end by `end`.
fn find_runs(data: &[u8], start: usize, end: usize, runs: &mut Vec<Run>) -> Freq {
    runs.clear();
    let mut freq = Freq {
        lit: [0; LITLEN],
        runs: 0,
    };
    freq.lit[EOB] = 1;
    let mut tabs = [[0u32; 256]; 4];
    let mut lit_start = start;
    let mut take = |i: usize, len: usize, lit_start: &mut usize| {
        count(&mut tabs, &data[*lit_start..i]);
        freq.lit[len_code(len).0] += 1;
        freq.runs += 1;
        runs.push(Run {
            lits: (i - *lit_start) as u32,
            len: len as u32,
        });
        *lit_start = i + len;
    };
    // Position 0 has nothing before it.
    let mut i = start.max(1);
    while i + 8 <= end {
        // Byte k of `e` is zero when byte i + k equals the one before it, so 4 zero bytes from
        // k on start a run at i + k. None among the first 5 positions: step past them.
        let m = zero_quads(load64(data, i) ^ load64(data, i - 1));
        if m == 0 {
            i += 5;
            continue;
        }
        i += (m.trailing_zeros() / 8) as usize;
        let len = 4 + run_len(data, i + 4, (end - i).min(MAX_MATCH) - 4);
        take(i, len, &mut lit_start);
        i += len;
    }
    // The block's last few positions, one at a time.
    while i + 4 <= end {
        let b = data[i - 1];
        if data[i..i + 4].iter().all(|&x| x == b) {
            let len = 4 + run_len(data, i + 4, (end - i).min(MAX_MATCH) - 4);
            take(i, len, &mut lit_start);
            i += len;
        } else {
            i += 1;
        }
    }
    count(&mut tabs, &data[lit_start..end]);
    for (b, f) in freq.lit[..256].iter_mut().enumerate() {
        *f += tabs[0][b] + tabs[1][b] + tabs[2][b] + tabs[3][b];
    }
    runs.push(Run {
        lits: (end - lit_start) as u32,
        len: 0,
    });
    freq
}

/// The bit writer: bits go out least significant first (RFC 1951 3.1.1). Bits gather in `acc`
/// and go to the buffer 8 bytes at a time with `flush`, which keeps at most 7 behind; between
/// flushes at most 56 bits may be put. The buffer is kept 16 bytes longer than what is written.
///
/// The hot loop (`write_block`) copies the state into a local `Acc` and writes through a plain
/// slice, so that the compiler keeps it in registers.
struct Bits {
    buf: Vec<u8>,
    w: Acc,
}

/// Where the next byte goes, and the bits not yet written.
#[derive(Clone, Copy)]
struct Acc {
    at: usize,
    acc: u64,
    n: u32,
}

impl Acc {
    /// Adds the `len` low bits of `v` (`v` below `2^len`).
    #[inline(always)]
    fn put(&mut self, v: u64, len: u32) {
        self.acc |= v << self.n;
        self.n += len;
    }

    /// Writes out the whole bytes gathered.
    #[inline(always)]
    fn flush(&mut self, buf: &mut [u8]) {
        buf[self.at..self.at + 8].copy_from_slice(&self.acc.to_le_bytes());
        let bytes = self.n / 8;
        self.at += bytes as usize;
        // `n` is at most 63, so the shift is at most 56.
        self.acc >>= bytes * 8;
        self.n &= 7;
    }
}

impl Bits {
    /// A writer appending to `out`.
    fn new(out: Vec<u8>) -> Bits {
        let at = out.len();
        let mut b = Bits {
            buf: out,
            w: Acc { at, acc: 0, n: 0 },
        };
        b.room(0);
        b
    }

    /// Makes room for `bytes` more bytes.
    fn room(&mut self, bytes: usize) {
        let need = self.w.at + bytes + 16;
        if self.buf.len() < need {
            self.buf.resize(need, 0);
        }
    }

    /// Writes the `len` low bits of `v` (at most 56).
    fn send(&mut self, v: u64, len: u32) {
        self.w.put(v, len);
        self.w.flush(&mut self.buf);
    }

    /// Pads to a whole byte with zero bits.
    fn align(&mut self) {
        self.w.n = self.w.n.div_ceil(8) * 8;
        self.w.flush(&mut self.buf);
    }

    /// Appends whole bytes (after `align`).
    fn bytes(&mut self, b: &[u8]) {
        self.room(b.len());
        let at = self.w.at;
        self.buf[at..at + b.len()].copy_from_slice(b);
        self.w.at += b.len();
    }

    /// The output, the last bits padded to a byte.
    fn finish(mut self) -> Vec<u8> {
        self.align();
        self.buf.truncate(self.w.at);
        self.buf
    }
}

/// A Huffman code over up to `LITLEN` symbols: each symbol's length in bits (0: unused) and its
/// code, bit-reversed so that it can be written least significant bit first.
struct Code {
    len: [u8; LITLEN],
    code: [u16; LITLEN],
}

impl Code {
    /// The canonical code (RFC 1951 3.2.2) for `freq` (at most `LITLEN` symbols), no code
    /// longer than `limit` bits.
    fn new(freq: &[u32], limit: u32) -> Code {
        let mut c = Code {
            len: [0; LITLEN],
            code: [0; LITLEN],
        };
        lengths(freq, limit, &mut c.len);
        let mut count = [0u16; 16];
        for &l in &c.len {
            count[usize::from(l)] += 1;
        }
        count[0] = 0;
        let mut next = [0u16; 16];
        let mut code = 0u16;
        for bits in 1..16 {
            code = (code + count[bits - 1]) << 1;
            next[bits] = code;
        }
        for (k, &l) in c.len.iter().enumerate() {
            if l != 0 {
                let v = next[usize::from(l)];
                next[usize::from(l)] += 1;
                c.code[k] = v.reverse_bits() >> (16 - u32::from(l));
            }
        }
        c
    }

    /// Writes symbol `s` (then flushes).
    fn send(&self, bits: &mut Bits, s: usize) {
        bits.send(u64::from(self.code[s]), u32::from(self.len[s]));
    }

    /// Each symbol's code in the low 16 bits and its length above.
    fn entries(&self) -> [u32; LITLEN] {
        let mut e = [0u32; LITLEN];
        for (k, v) in e.iter_mut().enumerate() {
            *v = u32::from(self.code[k]) | (u32::from(self.len[k]) << 16);
        }
        e
    }

    /// The number of symbols to send: through the last used one, at least `min`.
    fn used(&self, min: usize) -> usize {
        self.len
            .iter()
            .rposition(|&l| l != 0)
            .map_or(0, |k| k + 1)
            .max(min)
    }
}

/// Huffman code lengths for `freq` (0 for an unused symbol), none above `limit`. At least two
/// symbols get a length, so the code is complete: when fewer than two are used, the first
/// unused symbols are added with count 1.
fn lengths(freq: &[u32], limit: u32, len: &mut [u8]) {
    // Leaves: count in the high bits, symbol in the low 16, so sorting orders by count and then
    // symbol.
    let mut leaves = [0u64; LITLEN];
    let mut m = 0;
    for (s, &f) in freq.iter().enumerate() {
        if f != 0 {
            leaves[m] = (u64::from(f) << 16) | s as u64;
            m += 1;
        }
    }
    let mut s = 0;
    while m < 2 {
        if freq[s] == 0 {
            leaves[m] = (1 << 16) | s as u64;
            m += 1;
        }
        s += 1;
    }
    let leaves = &mut leaves[..m];
    // Shell sort with Ciura's gaps (at most `LITLEN` leaves): a few thousand steps, and far
    // less code in the WASM than the standard library's sort.
    for gap in [132, 57, 23, 10, 4, 1] {
        for k in gap..m {
            let v = leaves[k];
            let mut j = k;
            while j >= gap && leaves[j - gap] > v {
                leaves[j] = leaves[j - gap];
                j -= gap;
            }
            leaves[j] = v;
        }
    }
    let mut weight = [0u64; 2 * LITLEN];
    for (w, &l) in weight.iter_mut().zip(leaves.iter()) {
        *w = l >> 16;
    }
    while huffman(&mut weight, leaves, len) > limit {
        // Too deep: flatten the counts and build again. Halving (rounding up) keeps every count
        // at least 1 and keeps their order, so the leaves stay sorted.
        for w in &mut weight[..m] {
            *w = w.div_ceil(2);
        }
    }
}

/// Huffman's algorithm on `m` leaves (at least two, at most `LITLEN`) sorted by weight, their
/// weights in `weight[..m]` and their symbols in the low 16 bits of `leaves`. Writes each
/// symbol's depth into `len` and returns the largest.
///
/// The merged nodes come out in order of weight, so the two lightest nodes are always at the
/// front of the leaves or of the merged nodes (the two-queue method, van Leeuwen 1976).
fn huffman(weight: &mut [u64; 2 * LITLEN], leaves: &[u64], len: &mut [u8]) -> u32 {
    let m = leaves.len();
    // Nodes 0..m are the leaves, m..2m-1 the merged nodes in creation order; `parent` of each.
    let mut parent = [0u16; 2 * LITLEN];
    let (mut li, mut ni) = (0, m);
    for k in m..2 * m - 1 {
        let mut pick = || {
            if li < m && (ni == k || weight[li] <= weight[ni]) {
                li += 1;
                li - 1
            } else {
                ni += 1;
                ni - 1
            }
        };
        let (a, b) = (pick(), pick());
        weight[k] = weight[a] + weight[b];
        parent[a] = k as u16;
        parent[b] = k as u16;
    }
    // Depths from the root (the last node) down: parents come after their children.
    let mut depth = [0u8; 2 * LITLEN];
    for k in (0..2 * m - 2).rev() {
        depth[k] = depth[usize::from(parent[k])] + 1;
    }
    len.fill(0);
    let mut max = 0;
    for (k, &l) in leaves.iter().enumerate() {
        len[(l & 0xFFFF) as usize] = depth[k];
        max = max.max(u32::from(depth[k]));
    }
    max
}

/// The code length sequence of a dynamic block's header, run-length coded with symbols 16
/// (repeat the last length 3 to 6 times), 17 (3 to 10 zeros) and 18 (11 to 138 zeros):
/// `(symbol, extra bits)` pairs.
fn run_lengths(lens: &[u8], out: &mut Vec<(u8, u8)>) {
    out.clear();
    let mut i = 0;
    while i < lens.len() {
        let l = lens[i];
        let mut run = 1;
        while i + run < lens.len() && lens[i + run] == l {
            run += 1;
        }
        i += run;
        if l == 0 {
            while run >= 11 {
                let n = run.min(138);
                out.push((18, (n - 11) as u8));
                run -= n;
            }
            if run >= 3 {
                out.push((17, (run - 3) as u8));
                run = 0;
            }
        } else {
            out.push((l, 0));
            run -= 1;
            while run >= 3 {
                let n = run.min(6);
                out.push((16, (n - 3) as u8));
                run -= n;
            }
        }
        for _ in 0..run {
            out.push((l, 0));
        }
    }
}

/// Extra bits of the code length symbols 16, 17 and 18.
fn clen_extra(s: u8) -> u32 {
    match s {
        16 => 2,
        17 => 3,
        18 => 7,
        _ => 0,
    }
}

/// Writes `data[start..end]` as one dynamic Huffman block, or as stored blocks when those are
/// smaller.
fn write_block(
    data: &[u8],
    start: usize,
    end: usize,
    runs: &[Run],
    freq: &Freq,
    last: bool,
    bits: &mut Bits,
) {
    let lit = Code::new(&freq.lit, LIT_LIMIT);
    let nlit = lit.used(257);
    // Distances: only symbol 0 (distance 1) is used. Two 1-bit codes keep the code complete, so
    // distance 1 is a single 0 bit.
    let ndist = 2;
    let mut all = Vec::with_capacity(nlit + ndist);
    all.extend_from_slice(&lit.len[..nlit]);
    all.extend_from_slice(&[1, 1]);
    let mut rl = Vec::with_capacity(all.len());
    run_lengths(&all, &mut rl);
    let mut cfreq = [0u32; 19];
    for &(s, _) in &rl {
        cfreq[usize::from(s)] += 1;
    }
    let clen = Code::new(&cfreq, 7);
    let nclen = CLEN_ORDER
        .iter()
        .rposition(|&s| clen.len[s] != 0)
        .map_or(0, |k| k + 1)
        .max(4);

    // The block's size in bits, header included, to compare with stored blocks.
    let mut size = 3 + 5 + 5 + 4 + 3 * nclen as u64;
    for &(s, _) in &rl {
        size += u64::from(clen.len[usize::from(s)]) + u64::from(clen_extra(s));
    }
    for (s, &f) in freq.lit.iter().enumerate() {
        let extra = if (265..285).contains(&s) {
            (s as u64 - 261) / 4
        } else {
            0
        };
        size += u64::from(f) * (u64::from(lit.len[s]) + extra);
    }
    size += u64::from(freq.runs);
    // Stored: 3 header bits padded to a byte, then LEN and NLEN, per 65535 bytes.
    let n = end - start;
    let stored = (n.div_ceil(65535).max(1) * 5 + n) as u64 * 8 + 7;
    if stored <= size {
        write_stored(&data[start..end], last, bits);
        return;
    }

    bits.room(size.div_ceil(8) as usize);
    bits.send(u64::from(last) | (2 << 1), 3);
    bits.send((nlit - 257) as u64, 5);
    bits.send((ndist - 1) as u64, 5);
    bits.send((nclen - 4) as u64, 4);
    for &s in &CLEN_ORDER[..nclen] {
        bits.send(u64::from(clen.len[s]), 3);
    }
    for &(s, x) in &rl {
        clen.send(bits, usize::from(s));
        bits.send(u64::from(x), clen_extra(s));
    }
    let lt = lit.entries();
    // One literal: its code and length.
    let enc = |b: u8| {
        let e = lt[usize::from(b)];
        (u64::from(e & 0xFFFF), e >> 16)
    };
    let buf = &mut bits.buf[..];
    let mut w = bits.w;
    let mut at = start;
    for r in runs {
        let lits = &data[at..at + r.lits as usize];
        // Four literals (at most 56 bits) per flush.
        let (quads, rest) = lits.as_chunks::<4>();
        for &[a, b, c, d] in quads {
            let (va, la) = enc(a);
            let (vb, lb) = enc(b);
            let (vc, lc) = enc(c);
            let (vd, ld) = enc(d);
            let lab = la + lb;
            w.put(
                va | (vb << la) | (vc << lab) | (vd << (lab + lc)),
                lab + lc + ld,
            );
            w.flush(buf);
        }
        for &a in rest {
            let (va, la) = enc(a);
            w.put(va, la);
        }
        w.flush(buf);
        at += r.lits as usize;
        if r.len != 0 {
            // Length code and extra bits (at most 19), then distance 1's code: one 0 bit.
            let (s, e, x) = len_code(r.len as usize);
            let ls = lt[s] >> 16;
            w.put(u64::from(lt[s] & 0xFFFF) | (u64::from(x) << ls), ls + e + 1);
            w.flush(buf);
            at += r.len as usize;
        }
    }
    bits.w = w;
    lit.send(bits, EOB);
}

/// Writes `data` as stored blocks (at most 65535 bytes each); the last is final if `last`.
fn write_stored(data: &[u8], last: bool, bits: &mut Bits) {
    let mut chunks = data.chunks(65535).peekable();
    if data.is_empty() {
        bits.send(u64::from(last), 3);
        bits.align();
        bits.bytes(&[0, 0, 0xFF, 0xFF]);
        return;
    }
    while let Some(c) = chunks.next() {
        let fin = last && chunks.peek().is_none();
        bits.send(u64::from(fin), 3);
        bits.align();
        let len = c.len() as u16;
        let n = !len;
        bits.bytes(&[len as u8, (len >> 8) as u8, n as u8, (n >> 8) as u8]);
        bits.bytes(c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 1951 3.2.5's table: each length symbol's base length and extra bits.
    const LEN_BASE: [usize; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LEN_EXTRA: [u32; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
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

    /// Compresses `payload` as the rows of a `w` x `h` 8-bit grey PNG (each row given filter
    /// type 0) and decodes that PNG with the `png` crate: an independent inflate.
    fn round_trip(payload: &[u8], w: usize) -> Vec<u8> {
        let h = payload.len() / w;
        assert_eq!(payload.len(), w * h);
        let mut raw = Vec::with_capacity((w + 1) * h);
        for row in payload.chunks_exact(w) {
            raw.push(0);
            raw.extend_from_slice(row);
        }
        let mut z = Vec::new();
        zlib(&raw, &mut z);
        let chunk = |png: &mut Vec<u8>, ty: &[u8; 4], data: &[u8]| {
            png.extend_from_slice(&(data.len() as u32).to_be_bytes());
            let at = png.len();
            png.extend_from_slice(ty);
            png.extend_from_slice(data);
            let crc = crate::encode::crc32(0, &png[at..]);
            png.extend_from_slice(&crc.to_be_bytes());
        };
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&(w as u32).to_be_bytes());
        ihdr.extend_from_slice(&(h as u32).to_be_bytes());
        ihdr.extend_from_slice(&[8, 0, 0, 0, 0]);
        chunk(&mut png, b"IHDR", &ihdr);
        chunk(&mut png, b"IDAT", &z);
        chunk(&mut png, b"IEND", &[]);
        let mut dec = png::Decoder::new(std::io::Cursor::new(png));
        dec.set_limits(png::Limits { bytes: 1 << 30 });
        let mut r = dec.read_info().expect("png header");
        let mut buf = vec![0; r.output_buffer_size().expect("size")];
        let info = r.next_frame(&mut buf).expect("inflates");
        buf.truncate(info.buffer_size());
        buf
    }

    fn check(name: &str, payload: &[u8], w: usize) {
        let payload = &payload[..payload.len() / w * w];
        assert!(
            round_trip(payload, w) == payload,
            "{name}: decoded bytes differ"
        );
    }

    #[test]
    fn round_trips_through_an_independent_decoder() {
        let noise = random_bytes(3 * BLOCK + 1000, 1);
        let zeros = vec![0u8; 2 * BLOCK + 999];
        // Few symbols, random order: literals only, a skewed code.
        let small: Vec<u8> = random_bytes(BLOCK + 77, 2).iter().map(|b| b % 5).collect();
        let period = |p: usize, n: usize| -> Vec<u8> {
            let unit = random_bytes(p, p as u64);
            (0..n).map(|i| unit[i % p]).collect()
        };
        check("1 byte", &[7], 1);
        check("3 bytes", &[1, 2, 3], 3);
        check("noise (stored)", &noise, 1000);
        check("zeros", &zeros, 999);
        check("small alphabet", &small, 77);
        for p in [1, 3, 7, 258, 1000, 32767, 32768, 32769] {
            check(&format!("period {p}"), &period(p, 3 * 32768 + 5), 5);
        }
        // Stored, then compressible, then stored blocks: the bit position across both kinds.
        let mixed = [&noise[..BLOCK], &zeros[..BLOCK + 3], &noise[..2 * BLOCK]].concat();
        check("mixed", &mixed, 1);
        let mixed = [&zeros[..BLOCK - 5], &noise[..BLOCK + 10], &small[..BLOCK]].concat();
        check("mixed 2", &mixed, 5);
        // Matches up to and across a block's end.
        for n in [
            BLOCK - 1,
            BLOCK,
            BLOCK + 1,
            BLOCK + 3,
            BLOCK + 4,
            BLOCK + 258,
        ] {
            check(&format!("{n} zeros"), &zeros[..n], 1);
        }
    }

    #[test]
    fn compresses_what_it_can_and_stores_noise() {
        let mut z = Vec::new();
        deflate(&vec![0u8; 100_000], &mut z);
        // One literal, then 388 runs, 2 bits each (length 258 and distance 1 get 1-bit codes).
        assert!(z.len() < 160, "zeros: {} bytes", z.len());
        let noise = random_bytes(200_000, 3);
        z.clear();
        deflate(&noise, &mut z);
        // Stored: 5 header bytes per 65535 bytes of a block, and nothing else.
        let headers: usize = (0..200_000)
            .step_by(BLOCK)
            .map(|s| 5 * (200_000 - s).min(BLOCK).div_ceil(65535))
            .sum();
        assert_eq!(z.len(), 200_000 + headers);
    }

    #[test]
    fn runs_of_4_or_more_become_matches_and_nothing_else_does() {
        // Literals 1, 2, 3, then a run of `n` copies of 9 (the 9 before it is a literal).
        let mut runs = Vec::new();
        for n in 1..=270 {
            let mut d = vec![1, 2, 3, 9];
            d.extend(std::iter::repeat_n(9, n));
            d.extend([5, 6, 7]);
            find_runs(&d, 0, d.len(), &mut runs);
            let got: Vec<(u32, u32)> = runs.iter().map(|r| (r.lits, r.len)).collect();
            let want = match n {
                // Too short: all literals.
                0..=3 => vec![(d.len() as u32, 0)],
                // Up to 258 in one match.
                4..=258 => vec![(4, n as u32), (3, 0)],
                // The rest: a second match if 4 or more are left, else literals.
                _ if n - 258 >= 4 => vec![(4, 258), (0, n as u32 - 258), (3, 0)],
                _ => vec![(4, 258), (n as u32 - 258 + 3, 0)],
            };
            assert_eq!(got, want, "run of {n}");
        }
        // Repeats at other distances are left as literals.
        let d: Vec<u8> = (0..1000).map(|i| (i % 7) as u8).collect();
        find_runs(&d, 0, d.len(), &mut runs);
        assert_eq!(runs.len(), 1);
        // A run continues the last byte of the block before.
        let d = [vec![4u8; 10], vec![4u8; 10]].concat();
        find_runs(&d, 10, 20, &mut runs);
        let got: Vec<(u32, u32)> = runs.iter().map(|r| (r.lits, r.len)).collect();
        assert_eq!(got, [(0, 10), (0, 0)]);
    }

    #[test]
    fn length_codes_follow_the_rfc_table() {
        for len in 3..=258 {
            // The last symbol whose base is at most `len` (258 has its own symbol, 285).
            let k = LEN_BASE.iter().rposition(|&b| b <= len).unwrap();
            let (s, e, x) = len_code(len);
            assert_eq!(
                (s, e, x as usize),
                (257 + k, LEN_EXTRA[k], len - LEN_BASE[k]),
                "{len}"
            );
        }
    }

    /// Kraft's sum of a code's lengths, in units of 2^-15: 2^15 for a complete code.
    fn kraft(len: &[u8]) -> u32 {
        len.iter()
            .filter(|&&l| l != 0)
            .map(|&l| 1 << (15 - u32::from(l)))
            .sum()
    }

    #[test]
    fn codes_are_complete_and_within_their_limit() {
        // Fibonacci counts make the deepest possible tree: 285 levels without a limit.
        let mut fib = [0u32; LITLEN];
        let (mut a, mut b) = (1u32, 1u32);
        for f in fib.iter_mut().take(40) {
            *f = a;
            (a, b) = (b, a.saturating_add(b));
        }
        let mut one = [0u32; 30];
        one[7] = 9;
        let none = [0u32; 19];
        let mut clen = [0u32; 19];
        for (k, f) in clen.iter_mut().enumerate() {
            *f = 1 << k.min(30);
        }
        let mut flat = [5u32; LITLEN];
        flat[3] = 0;
        for (name, len, limit) in [
            ("fibonacci", Code::new(&fib, 15).len.to_vec(), 15),
            ("one symbol", Code::new(&one, 15).len.to_vec(), 15),
            ("no symbol", Code::new(&none, 7).len.to_vec(), 7),
            ("powers of two", Code::new(&clen, 7).len.to_vec(), 7),
            ("flat", Code::new(&flat, 15).len.to_vec(), 15),
        ] {
            assert_eq!(kraft(&len), 1 << 15, "{name}: complete");
            assert!(len.iter().all(|&l| u32::from(l) <= limit), "{name}: limit");
            assert!(len.iter().filter(|&&l| l != 0).count() >= 2, "{name}");
        }
        assert_eq!(Code::new(&one, 15).len[7], 1);
        // Unused symbols get no code; flat counts give 8 or 9 bits.
        let f = Code::new(&flat, 15);
        assert_eq!(f.len[3], 0);
        assert!(
            f.len
                .iter()
                .enumerate()
                .all(|(k, &l)| k == 3 || l == 8 || l == 9)
        );
    }

    #[test]
    fn huffman_lengths_are_optimal_when_within_the_limit() {
        // Counts 8, 1, 4, 1, 2: lengths 1, 4, 2, 4, 3 (weighted 37, the minimum).
        let w = [8u32, 1, 4, 1, 2];
        let mut len = [0u8; 5];
        lengths(&w, 15, &mut len);
        assert_eq!(len, [1, 4, 2, 4, 3]);
        // Limited to 3 bits: the counts are flattened until the tree fits.
        lengths(&w, 3, &mut len);
        assert!(
            len.iter().all(|&l| l <= 3) && kraft(&len) == 1 << 15,
            "{len:?}"
        );
    }

    #[test]
    fn code_lengths_run_length_coding() {
        let mut rl = Vec::new();
        let lens: Vec<u8> = [vec![8; 8], vec![0; 150], vec![5; 2], vec![0; 4], vec![7]].concat();
        run_lengths(&lens, &mut rl);
        assert_eq!(
            rl,
            [
                (8, 0),
                (16, 3),
                (8, 0),
                (18, 127),
                (18, 1),
                (5, 0),
                (5, 0),
                (17, 1),
                (7, 0),
            ]
        );
        // Decoding it gives the lengths back.
        let mut back = Vec::new();
        for &(s, x) in &rl {
            match s {
                16 => {
                    let l = *back.last().unwrap();
                    back.extend(std::iter::repeat_n(l, usize::from(x) + 3));
                }
                17 => back.extend(std::iter::repeat_n(0, usize::from(x) + 3)),
                18 => back.extend(std::iter::repeat_n(0, usize::from(x) + 11)),
                l => back.push(l),
            }
        }
        assert_eq!(back, lens);
    }
}
