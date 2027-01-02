//! T.800 Annex D, coefficient bit modelling for one code-block.

use crate::{corrupt, unsupported, PErr, R};

#[path = "mq.rs"]
mod mq;

const RUN: usize = 17;
const UNIFORM: usize = 18;

// The model visits the same decisions in both directions. The encoder
// codes and returns its input. The decoder ignores it and returns a bit.
trait Coder {
    const RAW: bool = false;
    fn bit(&mut self, label: usize, input: bool) -> bool;
    fn reset(&mut self);
}

#[derive(Clone, Copy, Default)]
struct Cell {
    source: i32,
    value: i32,
    visited: u32,
    // Significant neighbours: H + 4 V + 16 D, with H,V <= 2 and D <= 4.
    neighbours: u8,
}

impl Cell {
    fn bit(self, mask: u32) -> bool {
        self.source.unsigned_abs() & mask != 0
    }
}

// Table D.1. The horizontal high-pass band swaps the two axes.
fn significance(n: u8, band: u8) -> usize {
    let (mut h, mut v, d) = (n & 3, (n >> 2) & 3, n >> 4);
    if band == 3 {
        return match d {
            0 => (h + v).min(2) as usize,
            1 => 3 + (h + v).min(2) as usize,
            2 => 6 + usize::from(h + v != 0),
            _ => 8,
        };
    }
    if band == 1 {
        std::mem::swap(&mut h, &mut v);
    }
    match (h, v, d) {
        (0, 0, _) => d.min(2) as usize,
        (0, 1, _) => 3,
        (0, _, _) => 4,
        (1, 0, 0) => 5,
        (1, 0, _) => 6,
        (1, _, _) => 7,
        _ => 8,
    }
}

// Tables D.2 and D.3. Opposite signs cancel. Neighbours with the same
// sign contribute only once.
fn sign_label(h: i32, v: i32) -> (usize, bool) {
    let negative = h < 0 || (h == 0 && v < 0);
    let label = if h == 0 { 9 + v.signum().abs() } else { 12 + h.signum() * v.signum() };
    (label as usize, negative)
}

struct Block {
    cells: Vec<Cell>,
    stride: usize,
    height: usize,
    band: u8,
    style: u8,
}

impl Block {
    fn new(w: usize, h: usize, band: u8, style: u8) -> Self {
        // The one-cell border represents the insignificant exterior.
        Self {
            cells: vec![Cell::default(); (w + 2) * (h + 2)],
            stride: w + 2, height: h, band, style,
        }
    }

    fn sign<C: Coder>(&mut self, coder: &mut C, i: usize, mask: u32, row: usize) {
        let s = self.stride;
        let cells = &mut self.cells;
        let h = cells[i - 1].value.signum() + cells[i + 1].value.signum();
        let mut v = cells[i - s].value.signum();
        if row != 3 || self.style & 8 == 0 {
            v += cells[i + s].value.signum();
        }
        let (label, xor) = sign_label(h, v);
        let xor = xor && !C::RAW; // Equation D-2
        let negative = coder.bit(label, (cells[i].source < 0) ^ xor) ^ xor;
        // Keep the midpoint of the remaining interval after every
        // decision, so a pass boundary can stop anywhere in a plane.
        let magnitude = (mask | (mask >> 1)) as i32;
        cells[i].value = if negative { -magnitude } else { magnitude };
        cells[i - 1].neighbours += 1;
        cells[i + 1].neighbours += 1;
        cells[i + s].neighbours += 4;
        cells[i + s - 1].neighbours += 16;
        cells[i + s + 1].neighbours += 16;
        // D.7: the next stripe must not contribute to the current one.
        if row != 0 || self.style & 8 == 0 {
            cells[i - s].neighbours += 4;
            cells[i - s - 1].neighbours += 16;
            cells[i - s + 1].neighbours += 16;
        }
    }

    fn pass(&mut self, coder: &mut impl Coder, pass: usize, planes: usize) -> R<()> {
        let mask = 1u32 << (planes - 1 - pass.div_ceil(3));
        let kind = pass % 3; // cleanup, propagation, refinement
        let s = self.stride;
        for y in (0..self.height).step_by(4) {
            let rows = (self.height - y).min(4);
            for x in 1..s - 1 {
                let top = (y + 1) * s + x;
                let mut start = 0;
                if kind == 0 && rows == 4 && (0..4).all(|r| {
                    let c = self.cells[top + r * s];
                    c.neighbours == 0 && c.value == 0 && c.visited != mask
                }) {
                    // Table D.5: the first significant bit is implicit.
                    let first = (0..4).find(|&r| self.cells[top + r * s].bit(mask)).unwrap_or(4);
                    if !coder.bit(RUN, first != 4) {
                        continue;
                    }
                    let hi = coder.bit(UNIFORM, first & 2 != 0);
                    let lo = coder.bit(UNIFORM, first & 1 != 0);
                    let row = 2 * usize::from(hi) + usize::from(lo);
                    self.sign(coder, top + row * s, mask, row);
                    start = row + 1;
                }
                for row in start..rows {
                    let i = top + row * s;
                    let c = self.cells[i];
                    if c.visited == mask {
                        continue;
                    }
                    if kind == 2 {
                        if c.value == 0 {
                            continue;
                        }
                        let old = c.value.unsigned_abs();
                        let label = if old >> 2 >= mask {
                            16
                        } else {
                            14 + usize::from(c.neighbours != 0)
                        };
                        let bit = coder.bit(label, c.bit(mask));
                        let magnitude = (if bit { old } else { old & !mask }) | (mask >> 1);
                        self.cells[i].value = c.value.signum() * magnitude as i32;
                    } else if c.value == 0 && (kind == 0 || c.neighbours != 0) {
                        if kind == 1 {
                            self.cells[i].visited = mask;
                        }
                        if coder.bit(significance(c.neighbours, self.band), c.bit(mask)) {
                            self.sign(coder, i, mask, row);
                        }
                    }
                }
            }
        }
        if kind == 0 && self.style & 32 != 0 {
            for expected in [true, false, true, false] {
                if coder.bit(UNIFORM, expected) != expected {
                    return Err(corrupt("invalid_bitstream", "wrong JPEG 2000 segmentation symbol"));
                }
            }
        }
        if self.style & 2 != 0 {
            coder.reset();
        }
        Ok(())
    }
}

fn valid(w: usize, h: usize, band: u8) -> bool {
    (1..=1024).contains(&w) && (1..=1024).contains(&h) && w * h <= 4096 && band <= 3
}

pub(super) fn encode(samples: &[i32], w: usize, h: usize, band: u8) -> R<(Vec<u8>, usize)> {
    if !valid(w, h, band) || samples.len() != w * h {
        return Err(PErr::new("invalid_argument", "invalid_request", "invalid JPEG 2000 code-block"));
    }
    let max = samples.iter().map(|v| v.unsigned_abs()).max().unwrap_or(0);
    let planes = (32 - max.leading_zeros()) as usize;
    if planes == 0 {
        return Ok((Vec::new(), 0));
    }
    if planes > 31 {
        return Err(unsupported("unsupported_profile", "JPEG 2000 magnitude exceeds 31 bit-planes"));
    }
    let passes = 3 * planes - 2;
    let mut b = Block::new(w, h, band, 0);
    for (y, row) in samples.chunks_exact(w).enumerate() {
        for (x, &v) in row.iter().enumerate() {
            b.cells[(y + 1) * b.stride + x + 1].source = v;
        }
    }
    let mut coder = mq::Encoder::new();
    for pass in 0..passes {
        b.pass(&mut coder, pass, planes)?;
    }
    Ok((coder.finish(), passes))
}

pub(super) fn decode(bytes: &[u8], w: usize, h: usize, band: u8, planes: usize,
                     passes: usize, style: u8) -> R<Vec<i32>> {
    if passes == 0 && bytes.is_empty() {
        return decode_segments(&[], w, h, band, planes, style);
    }
    decode_segments(&[(bytes, passes)], w, h, band, planes, style)
}

// D.6 packs raw bits MSB first, skipping one stuffed bit after FF.
struct Raw<'a> {
    bytes: &'a [u8],
    current: u8,
    left: u8,
}

impl Coder for Raw<'_> {
    const RAW: bool = true;

    fn bit(&mut self, _: usize, _: bool) -> bool {
        if self.left == 0 {
            self.left = if self.current == 0xff { 7 } else { 8 };
            if let Some((&next, rest)) = self.bytes.split_first() {
                self.current = next;
                self.bytes = rest;
            } else {
                self.current = 0xff;
            }
        }
        self.left -= 1;
        self.current & (1 << self.left) != 0
    }

    fn reset(&mut self) {}
}

// Each entry spans one arithmetic or raw coding segment, including
// contributions from successive quality layers to that same segment.
pub(super) fn decode_segments(segments: &[(&[u8], usize)], w: usize, h: usize, band: u8,
                              planes: usize, style: u8) -> R<Vec<i32>> {
    if !valid(w, h, band) {
        return Err(corrupt("invalid_bitstream", "invalid JPEG 2000 code-block dimensions or band"));
    }
    if style & !0x3f != 0 || planes > 31 {
        return Err(unsupported("unsupported_profile", "unsupported JPEG 2000 coding style or precision"));
    }
    let mut b = Block::new(w, h, band, style);
    let mut coder = mq::Decoder::new(&[]);
    let mut pass = 0;
    let limit = (3 * planes).saturating_sub(2);
    for (i, &(bytes, count)) in segments.iter().enumerate() {
        // Tables D.8 and D.9. Bypass starts after the fourth cleanup.
        let bypass = style & 1 != 0;
        let raw = bypass && pass >= 10 && pass % 3 != 0;
        let capacity = if style & 4 != 0 {
            1
        } else if !bypass {
            limit
        } else if pass == 0 {
            10
        } else if raw {
            2
        } else {
            1
        };
        if count == 0 || count > limit - pass || count > capacity
            || (i + 1 != segments.len() && count < capacity)
        {
            return Err(corrupt("invalid_bitstream", "invalid JPEG 2000 segment pass count"));
        }
        let threshold = if raw { 0x80 } else { 0x90 };
        if bytes.windows(2).any(|p| p[0] == 0xff && p[1] >= threshold) {
            return Err(corrupt("invalid_bitstream", "invalid JPEG 2000 segment byte stuffing"));
        }
        if raw {
            let mut reader = Raw { bytes, current: 0, left: 0 };
            for n in pass..pass + count {
                b.pass(&mut reader, n, planes)?;
            }
        } else {
            coder.restart(bytes);
            for n in pass..pass + count {
                b.pass(&mut coder, n, planes)?;
            }
        }
        pass += count;
    }
    let mut result = Vec::with_capacity(w * h);
    for row in b.cells.chunks_exact(b.stride).skip(1).take(h) {
        result.extend(row[1..=w].iter().map(|c| c.value));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_d6_and_midpoints() {
        // Table D.6 expressed as one column in an otherwise empty block.
        // The four bytes were also checked with a one-resolution grayscale
        // codestream from an independent encoder.
        let samples = [10, 1, 3, -7];
        let (bytes, passes) = encode(&samples, 1, 4, 0).unwrap();
        assert_eq!(passes, 10);
        assert_eq!(bytes, [0x15, 0, 0x14, 0x1f]);
        for (count, expected) in [
            (1, [12, 0, 0, 0]),
            (3, [10, 0, 0, 0]),
            (4, [10, 0, 0, -6]),
            (5, [10, 0, 3, -6]),
            (6, [11, 0, 3, -7]),
            (8, [11, 1, 3, -7]),
            (10, samples),
        ] {
            assert_eq!(decode(&bytes, 1, 4, 0, 4, count, 0).unwrap(), expected);
        }
    }

    #[test]
    fn context_orientations_and_causal_stripes() {
        assert_eq!(significance(2, 0), 8);
        assert_eq!(significance(2, 1), 4);
        assert_eq!(significance(2, 2), 8);
        assert_eq!(significance(2, 3), 2);
        assert_eq!(significance(16 * 2 + 4, 3), 7);
        assert_eq!(sign_label(-2, 1), (11, true));
        assert_eq!(sign_label(0, -1), (10, true));
        for (style, expected) in [(0, 4), (8, 0)] {
            let mut b = Block::new(1, 5, 0, style);
            let i = 5 * b.stride + 1;
            b.sign(&mut mq::Encoder::new(), i, 1, 0);
            assert_eq!(b.cells[i - b.stride].neighbours, expected);
        }
    }

    #[test]
    fn partial_stripes_full_precision_and_empty() {
        let empty = encode(&[0; 12], 4, 3, 0).unwrap();
        assert_eq!(empty, (vec![], 0));
        assert_eq!(decode(&[], 4, 3, 0, 0, 0, 0).unwrap(), [0; 12]);
        let samples: Vec<_> = (0..4096i32).map(|n| match n % 97 {
            0 => i32::MAX,
            1 => -i32::MAX,
            _ => (n * 117 % 201) - 100,
        }).collect();
        for band in 0..4 {
            for (w, h) in [(64, 64), (41, 17), (3, 2)] {
                let src = &samples[..w * h];
                let (bytes, count) = encode(src, w, h, band).unwrap();
                assert_eq!(count, 91);
                assert!(bytes.windows(2).all(|p| p[0] != 0xff || p[1] < 0x90));
                assert_ne!(bytes.last(), Some(&0xff));
                assert_eq!(decode(&bytes, w, h, band, 31, count, 0).unwrap(), src);
            }
        }
    }

    #[test]
    fn bypass_has_unpredicted_sign_and_stuffed_bit() {
        let mut b = Block::new(2, 1, 0, 1);
        b.cells[5].source = -16;
        b.cells[6].source = -1;
        let mut enc = mq::Encoder::new();
        for n in 0..10 {
            b.pass(&mut enc, n, 5).unwrap();
        }
        // The fifth plane contributes raw significance 1, sign 1 and
        // refinement 0. The last cleanup has no decisions.
        let first = enc.finish();
        let segments: &[(&[u8], usize)] = &[(&first, 10), (&[0xc0], 2), (&[], 1)];
        assert_eq!(decode_segments(segments, 2, 1, 0, 5, 1).unwrap(), [-16, -1]);
        let mut raw = Raw { bytes: &[0xff, 0x40], current: 0, left: 0 };
        for _ in 0..9 {
            assert!(raw.bit(0, false));
        }
        assert!(!raw.bit(0, false));
    }

    #[test]
    fn pass_termination_reset_and_segmentation() {
        let mut b = Block::new(1, 4, 0, 2 | 4 | 32);
        for (i, v) in [10, 1, 3, -7].into_iter().enumerate() {
            b.cells[(i + 1) * 3 + 1].source = v;
        }
        let mut parts = Vec::new();
        for n in 0..10 {
            let mut coder = mq::Encoder::new();
            b.pass(&mut coder, n, 4).unwrap();
            parts.push(coder.finish());
        }
        let segments: Vec<_> = parts.iter().map(|s| (s.as_slice(), 1)).collect();
        assert_eq!(decode_segments(&segments, 1, 4, 0, 4, b.style).unwrap(), [10, 1, 3, -7]);
        let mut bad = mq::Encoder::new();
        bad.bit(0, true);
        bad.bit(9, false);
        for v in [true, false, true, true] {
            bad.bit(UNIFORM, v);
        }
        assert!(decode(&bad.finish(), 1, 1, 0, 1, 1, 32).is_err());
    }

    #[test]
    fn bounds_and_marker_emulation() {
        assert!(encode(&[i32::MIN], 1, 1, 0).is_err());
        assert!(decode(&[0xff, 0x90], 1, 1, 0, 1, 1, 0).is_err());
        assert!(decode(&[], usize::MAX, 11, 0, 1, 1, 0).is_err());
        assert!(decode(&[], 11, 11, 4, 1, 1, 0).is_err());
        assert!(decode(&[], 11, 11, 0, 2, usize::MAX, 0).is_err());
        assert!(decode(&[], 1, 1, 0, 2, 4, 4).is_err());
    }
}
