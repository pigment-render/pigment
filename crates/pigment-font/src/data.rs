//! Big-endian reads that never panic: a read past the end gives 0 (or an empty slice), so a
//! malformed table reads as empty instead of failing. Offsets add with saturation, so a huge
//! offset lands past the end rather than overflowing (`usize` is 32 bits in WASM).

pub(crate) fn u8_(d: &[u8], o: usize) -> u8 {
    d.get(o).copied().unwrap_or(0)
}

pub(crate) fn u16_(d: &[u8], o: usize) -> u16 {
    match o.checked_add(2).and_then(|e| d.get(o..e)) {
        Some(b) => u16::from_be_bytes([b[0], b[1]]),
        None => 0,
    }
}

pub(crate) fn i16_(d: &[u8], o: usize) -> i16 {
    u16_(d, o) as i16
}

pub(crate) fn u32_(d: &[u8], o: usize) -> u32 {
    match o.checked_add(4).and_then(|e| d.get(o..e)) {
        Some(b) => u32::from_be_bytes([b[0], b[1], b[2], b[3]]),
        None => 0,
    }
}

pub(crate) fn tag(d: &[u8], o: usize) -> [u8; 4] {
    u32_(d, o).to_be_bytes()
}

/// `d` from `o` on (empty past the end).
pub(crate) fn sub(d: &[u8], o: usize) -> &[u8] {
    d.get(o..).unwrap_or(&[])
}

/// The subtable at the 16-bit offset stored at `o` (empty when the offset is 0: no table).
pub(crate) fn off16(d: &[u8], o: usize) -> &[u8] {
    match u16_(d, o) {
        0 => &[],
        v => sub(d, v as usize),
    }
}

/// The subtable at the 32-bit offset stored at `o` (empty when the offset is 0).
pub(crate) fn off32(d: &[u8], o: usize) -> &[u8] {
    match u32_(d, o) {
        0 => &[],
        v => sub(d, v as usize),
    }
}

/// The index of `g` in a coverage table, if it is covered.
pub(crate) fn coverage(t: &[u8], g: u16) -> Option<u16> {
    let n = u16_(t, 2) as usize;
    match u16_(t, 0) {
        1 => {
            let (mut lo, mut hi) = (0, n);
            while lo < hi {
                let m = (lo + hi) / 2;
                let v = u16_(t, 4 + 2 * m);
                if v == g {
                    return Some(m as u16);
                }
                if v < g { lo = m + 1 } else { hi = m }
            }
            None
        }
        2 => {
            let (mut lo, mut hi) = (0, n);
            while lo < hi {
                let m = (lo + hi) / 2;
                let r = 4 + 6 * m;
                if g < u16_(t, r) {
                    hi = m;
                } else if g > u16_(t, r + 2) {
                    lo = m + 1;
                } else {
                    return Some(u16_(t, r + 4).wrapping_add(g - u16_(t, r)));
                }
            }
            None
        }
        _ => None,
    }
}

/// The class of `g` in a class definition table (0 when not listed, or no table).
pub(crate) fn class(t: &[u8], g: u16) -> u16 {
    match u16_(t, 0) {
        1 => {
            let start = u16_(t, 2);
            let n = u16_(t, 4);
            if g >= start && g - start < n {
                u16_(t, 6 + 2 * (g - start) as usize)
            } else {
                0
            }
        }
        2 => {
            let (mut lo, mut hi) = (0, u16_(t, 2) as usize);
            while lo < hi {
                let m = (lo + hi) / 2;
                let r = 4 + 6 * m;
                if g < u16_(t, r) {
                    hi = m;
                } else if g > u16_(t, r + 2) {
                    lo = m + 1;
                } else {
                    return u16_(t, r + 4);
                }
            }
            0
        }
        _ => 0,
    }
}
