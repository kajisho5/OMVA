//! PNG scanline reconstruction and adaptive filtering (W3C PNG §§8–9).

use crate::{corrupt, R};

pub(super) struct Format<'a> {
    pub depth: u8,
    pub color: u8,
    pub adam: bool,
    pub palette: &'a [u8],
    pub trns: &'a [u8],
}

// First column, first row and the two strides in final image coordinates.
const ADAM7: [(usize, usize, usize, usize); 7] = [
    (0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4),
    (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2),
];

fn paeth(left: u8, up: u8, corner: u8) -> u8 {
    // Distances from left + up - corner, with ties preferring left, then up.
    let a = i16::from(up) - i16::from(corner);
    let b = i16::from(left) - i16::from(corner);
    let c = (a + b).abs();
    if a.abs() <= b.abs() && a.abs() <= c {
        left
    } else if b.abs() <= c {
        up
    } else {
        corner
    }
}

fn average(left: u8, up: u8) -> u8 {
    ((u16::from(left) + u16::from(up)) / 2) as u8
}

fn unfilter(row: &mut [u8], prior: &[u8], bpp: usize, filter: u8) -> R<()> {
    // Above the first row all predictors see zeros. Up then has no
    // effect and Paeth always selects the byte to the left.
    match filter {
        0 => {}
        1 | 4 if prior.is_empty() || filter == 1 => {
            for i in bpp..row.len() {
                row[i] = row[i].wrapping_add(row[i - bpp]);
            }
        }
        2 => {
            for (value, &up) in row.iter_mut().zip(prior) {
                *value = value.wrapping_add(up);
            }
        }
        3 => {
            for i in 0..row.len() {
                let left = if i < bpp { 0 } else { row[i - bpp] };
                let up = prior.get(i).copied().unwrap_or(0);
                row[i] = row[i].wrapping_add(average(left, up));
            }
        }
        4 => {
            for i in 0..bpp {
                row[i] = row[i].wrapping_add(prior[i]);
            }
            for i in bpp..row.len() {
                let prediction = paeth(row[i - bpp], prior[i], prior[i - bpp]);
                row[i] = row[i].wrapping_add(prediction);
            }
        }
        _ => return Err(corrupt("invalid_bitstream", &format!("PNG scanline has filter {filter}, expected 0 to 4"))),
    }
    Ok(())
}

impl Format<'_> {
    pub(super) fn decode(&self, w: usize, h: usize, zlib: &[u8]) -> R<Vec<u8>> {
        let channels = match self.color {
            0 | 3 => 1,
            2 => 3,
            4 => 2,
            6 => 4,
            _ => return Err(corrupt("invalid_bitstream", "invalid PNG color type in scanline")),
        };
        let bits = usize::from(self.depth) * channels;
        let step = if self.depth == 16 { 8 } else { 4 };
        let overflow = || corrupt("invalid_bitstream", "PNG image dimensions overflow scanline size");
        let bytes = w.checked_mul(h).and_then(|n| n.checked_mul(step)).ok_or_else(overflow)?;
        let passes = if self.adam { &ADAM7[..] } else { &[(0, 0, 1, 1)] };
        let mut layout = Vec::new();
        let mut exact = 0usize;
        for &(x, y, dx, dy) in passes {
            let cols = w.saturating_sub(x).div_ceil(dx);
            let rows = h.saturating_sub(y).div_ceil(dy);
            if cols == 0 || rows == 0 { continue; }
            // Each reduced scanline is padded to a byte, even if it
            // contains only one bit. Empty passes have no filter bytes.
            let stride = 1 + cols.checked_mul(bits).ok_or_else(overflow)?.div_ceil(8);
            let len = rows.checked_mul(stride).ok_or_else(overflow)?;
            exact = exact.checked_add(len).ok_or_else(overflow)?;
            layout.push((x, y, dx, dy, stride, len));
        }
        let mut data = super::inflate::decompress(zlib, exact)?;
        if data.len() != exact {
            return Err(corrupt("invalid_bitstream", "PNG scanlines do not match image dimensions"));
        }
        let mut rgba = vec![0; bytes];
        let mut remaining = data.as_mut_slice();
        for (x, y, dx, dy, stride, len) in layout {
            let (pass, rest) = remaining.split_at_mut(len);
            remaining = rest;
            let mut prior: &[u8] = &[];
            for (line, scan) in pass.chunks_exact_mut(stride).enumerate() {
                let (filter, row) = scan.split_at_mut(1);
                unfilter(row, prior, bits.div_ceil(8), filter[0])?;
                let base = (y + line * dy) * w;
                if self.color == 6 && dx == 1 {
                    let start = (base + x) * step;
                    rgba[start..start + row.len()].copy_from_slice(row);
                    prior = row;
                    continue;
                }
                for (i, col) in (x..w).step_by(dx).enumerate() {
                    let start = (base + col) * step;
                    self.pixel(row, i, &mut rgba[start..start + step])?;
                }
                prior = row;
            }
        }
        Ok(rgba)
    }

    fn pixel(&self, row: &[u8], i: usize, out: &mut [u8]) -> R<()> {
        // Packed samples start with the high bits of each byte. Compare
        // transparency keys at source depth, before grayscale expansion.
        if self.color == 3 || (self.color == 0 && self.depth <= 8) {
            let depth = usize::from(self.depth);
            let offset = i * depth;
            let mask = 255u8 >> (8 - depth);
            let value = (row[offset / 8] >> (8 - depth - offset % 8)) & mask;
            if self.color == 3 {
                let index = usize::from(value);
                let rgb = self.palette.get(index * 3..index * 3 + 3).ok_or_else(|| {
                    corrupt("invalid_bitstream", &format!(
                        "PNG scanline uses palette index {index}, PLTE has {} entries", self.palette.len() / 3))
                })?;
                out[..3].copy_from_slice(rgb);
                out[3] = self.trns.get(index).copied().unwrap_or(255);
            } else {
                out[..3].fill(value * (255 / mask));
                out[3] = if self.trns.get(1).is_some_and(|key| key & mask == value) { 0 } else { 255 };
            }
            return Ok(());
        }

        let n = if self.depth == 16 { 2 } else { 1 };
        let gray = self.color & 2 == 0;
        let alpha = self.color & 4 != 0;
        let rgb = if gray { n } else { 3 * n };
        let start = i * if alpha { rgb + n } else { rgb };
        let source = &row[start..start + rgb];
        if gray {
            for channel in out[..3 * n].chunks_exact_mut(n) {
                channel.copy_from_slice(source);
            }
        } else {
            out[..3 * n].copy_from_slice(source);
        }
        if alpha {
            out[3 * n..].copy_from_slice(&row[start + rgb..start + rgb + n]);
        } else {
            let transparent = if n == 2 {
                self.trns == source
            } else {
                self.trns.as_chunks::<2>().0.iter().map(|pair| pair[1]).eq(source.iter().copied())
            };
            out[3 * n..].fill(if transparent { 0 } else { 255 });
        }
        Ok(())
    }
}

/// The caller has validated dimensions and supplied unpacked whole-byte pixels.
pub(super) fn encode(w: usize, h: usize, bpp: usize, pixels: &[u8]) -> Vec<u8> {
    let mut result = Vec::with_capacity(pixels.len() + h);
    let width = w * bpp;
    let mut residuals = [(); 4].map(|_| vec![0u8; width]);
    let zero = vec![0; width];
    let mut prior = zero.as_slice();
    for row in pixels.chunks_exact(width) {
        let [sub, up, avg, diagonal] = &mut residuals;
        sub[..bpp].copy_from_slice(&row[..bpp]);
        for i in 0..bpp {
            up[i] = row[i].wrapping_sub(prior[i]);
            avg[i] = row[i].wrapping_sub(prior[i] / 2);
            diagonal[i] = up[i];
        }
        for i in bpp..width {
            let left = row[i - bpp];
            sub[i] = row[i].wrapping_sub(left);
            up[i] = row[i].wrapping_sub(prior[i]);
            avg[i] = row[i].wrapping_sub(average(left, prior[i]));
            diagonal[i] = row[i].wrapping_sub(paeth(left, prior[i], prior[i - bpp]));
        }
        // Minimize the sum of absolute signed residuals. Score contiguous
        // byte arrays and retain the first filter in case of ties.
        let mut best = row;
        let mut cost = score(row);
        let mut filter = 0;
        for (index, bytes) in residuals.iter().enumerate() {
            let value = score(bytes);
            if value < cost {
                best = bytes;
                cost = value;
                filter = index + 1;
            }
        }
        result.push(filter as u8);
        result.extend_from_slice(best);
        prior = row;
    }
    result
}

// A group costs at most 16 * 128. Summing in small, fixed groups
// lets the compiler evaluate independent byte costs in parallel.
fn score(bytes: &[u8]) -> u64 {
    let (groups, tail) = bytes.as_chunks::<16>();
    let mut total = 0;
    for group in groups {
        let sum: u16 = group.iter().map(|&b| u16::from((b as i8).unsigned_abs())).sum();
        total += u64::from(sum);
    }
    total + tail.iter().map(|&b| u64::from((b as i8).unsigned_abs())).sum::<u64>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_and_signed_residuals() {
        let prior = [220, 125, 12, 254, 75, 8];
        let expected = [240, 120, 32, 8, 177, 225];
        let filtered = [
            expected,
            [240, 120, 48, 144, 145, 217],
            [20, 251, 20, 10, 102, 217],
            [130, 58, 162, 77, 124, 217],
            [20, 251, 20, 10, 102, 217],
        ];
        for (k, mut row) in filtered.into_iter().enumerate() {
            unfilter(&mut row, &prior, 2, k as u8).unwrap();
            assert_eq!(row, expected);
        }
        assert!(unfilter(&mut [0], &[], 1, 5).is_err());
        assert_eq!(encode(3, 2, 2, &[prior, expected].concat()),
                   [0, 220, 125, 12, 254, 75, 8, 2, 20, 251, 20, 10, 102, 217]);
        assert_eq!(paeth(3, 0, 1), 3);
        assert_eq!(paeth(0, 3, 1), 3);
        assert_eq!(paeth(0, 4, 2), 2);
        assert_eq!(score(&[128; 17]), 17 * 128);
        assert_eq!(score(&[255; 33]), 33);
    }

    #[test]
    fn small_adam7_passes() {
        // Raster values 1 through 15. The third pass is empty and each
        // first row uses Up, so the preceding pass cannot supply history.
        let compressed = [
            120, 1, 1, 22, 0, 233, 255,
            2, 1, 2, 5, 2, 3, 2, 11, 13, 15, 2, 2, 4, 2, 10, 10, 2, 6, 7, 8, 9, 10,
            4, 235, 0, 129,
        ];
        let fmt = Format { depth: 8, color: 0, adam: true, palette: &[], trns: &[] };
        let expected: Vec<u8> = (1..=15).flat_map(|v| [v, v, v, 255]).collect();
        assert_eq!(fmt.decode(5, 3, &compressed).unwrap(), expected);
        assert!(fmt.decode(6, 3, &compressed).is_err());
    }

    #[test]
    fn packed_gray_and_palette() {
        let mut fmt = Format { depth: 2, color: 0, adam: false, palette: &[], trns: &[255, 254] };
        let mut pixel = [0; 4];
        fmt.pixel(&[0b01_10_11_11], 1, &mut pixel).unwrap();
        assert_eq!(pixel, [170, 170, 170, 0]);
        fmt.color = 3;
        fmt.palette = &[5, 6, 7, 10, 11, 12];
        fmt.trns = &[24];
        fmt.pixel(&[0b00_01_10_11], 0, &mut pixel).unwrap();
        assert_eq!(pixel, [5, 6, 7, 24]);
        fmt.pixel(&[0b00_01_10_11], 1, &mut pixel).unwrap();
        assert_eq!(pixel, [10, 11, 12, 255]);
        assert!(fmt.pixel(&[0b00_01_10_11], 2, &mut pixel).is_err());
    }

    #[test]
    fn transparency_at_source_depth() {
        let mut fmt = Format {
            depth: 16, color: 2, adam: false, palette: &[], trns: &[10, 11, 20, 21, 30, 31],
        };
        let mut pixel = [0; 8];
        fmt.pixel(fmt.trns, 0, &mut pixel).unwrap();
        assert_eq!(pixel, [10, 11, 20, 21, 30, 31, 0, 0]);
        fmt.pixel(&[10, 11, 20, 21, 30, 32], 0, &mut pixel).unwrap();
        assert_eq!(pixel, [10, 11, 20, 21, 30, 32, 255, 255]);
        fmt.depth = 8;
        fmt.pixel(&[11, 21, 31], 0, &mut pixel[..4]).unwrap();
        assert_eq!(pixel[..4], [11, 21, 31, 0]);
        fmt.depth = 16;
        fmt.color = 4;
        fmt.trns = &[];
        fmt.pixel(&[4, 3, 2, 1], 0, &mut pixel).unwrap();
        assert_eq!(pixel, [4, 3, 4, 3, 4, 3, 2, 1]);
    }
}
