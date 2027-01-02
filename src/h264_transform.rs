//! The residual of an H.264 macroblock (§8.5): the levels are scaled as they
//! are read, and each block that has any is transformed and added to its
//! prediction.
//!
//! Nothing is stored for a block without levels, and nothing is cleared for
//! it. A block is stored with rows and columns exchanged, so that both passes
//! of the transform work on all rows, or columns, at once.

use crate::h264::{invalid_bitstream, tables, ScalingLists};
use crate::R;

/// How large one step of a level is: scaling list times normalisation
/// (LevelScale4x4 and LevelScale8x8, §8.5.9), by qP % 6 and position in the scan.
pub struct LevelScale {
    /// Intra Y, Cb, Cr, Inter Y, Cb, Cr.
    by4: [[[u16; 16]; 6]; 6],
    /// Intra Y, Inter Y.
    by8: [[[u16; 64]; 6]; 2],
}

impl LevelScale {
    pub fn new(lists: &ScalingLists) -> LevelScale {
        let by4 = |list: usize, qm: usize, scan: usize| {
            let at = tables::ZIGZAG_4X4[scan];
            let class = [[0, 2], [2, 1]][at / 4 % 2][at % 2];
            lists.l4[list][scan] as u16 * tables::LEVEL_SCALE_4X4[qm][class] as u16
        };
        let by8 = |list: usize, qm: usize, scan: usize| {
            let at = tables::ZIGZAG_8X8[scan];
            lists.l8[list][scan] as u16 * tables::LEVEL_SCALE_8X8[qm][at / 8][at % 8] as u16
        };
        use std::array::from_fn;
        LevelScale {
            by4: from_fn(|list| from_fn(|qm| from_fn(|scan| by4(list, qm, scan)))),
            by8: from_fn(|list| from_fn(|qm| from_fn(|scan| by8(list, qm, scan)))),
        }
    }
}

/// Where the scan positions of a block lie in it, with rows and columns
/// exchanged.
const PLACES_4X4: [u8; 16] = exchanged(&tables::ZIGZAG_4X4, 4);
const PLACES_8X8: [u8; 64] = exchanged(&tables::ZIGZAG_8X8, 8);

const fn exchanged<const N: usize>(scan: &[usize; N], width: usize) -> [u8; N] {
    let mut places = [0; N];
    let mut i = 0;
    while i < N {
        places[i] = (scan[i] % width * width + scan[i] / width) as u8;
        i += 1;
    }
    places
}

// Tables 8-13 and 8-14. Only coefficient levels follow the field
// scan. Scaling lists always use zig-zag order (§§8.5.6 and 8.5.7).
const FIELD_4X4: [usize; 16] = [
    0, 4, 1, 8, 12, 5, 9, 13, 2, 6, 10, 14, 3, 7, 11, 15,
];
const FIELD_8X8: [usize; 64] = [
    0, 8, 16, 1, 9, 24, 32, 17, 2, 25, 40, 48, 56, 33, 10, 3,
    18, 41, 49, 57, 26, 11, 4, 19, 34, 42, 50, 58, 27, 12, 5, 20,
    35, 43, 51, 59, 28, 13, 6, 21, 36, 44, 52, 60, 29, 14, 22, 37,
    45, 53, 61, 30, 7, 15, 38, 46, 54, 62, 23, 31, 39, 47, 55, 63,
];

const fn field_to_zigzag<const N: usize>(field: &[usize; N], zigzag: &[usize; N]) -> [usize; N] {
    let mut inverse = [0; N];
    let mut result = [0; N];
    let mut i = 0;
    while i < N {
        inverse[zigzag[i]] = i;
        i += 1;
    }
    i = 0;
    while i < N {
        result[i] = inverse[field[i]];
        i += 1;
    }
    result
}

/// A block of N coefficients whose levels are being read.
pub struct Block<'a, const N: usize> {
    coeffs: &'a mut [i32; N],
    factors: &'a [u16; N],
    places: &'a [u8; N],
    /// qP / 6
    shift: u32,
    /// The sum of the magnitudes of all coefficients.
    size: u64,
}

impl<'a, const N: usize> Block<'a, N> {
    /// All coefficients are 0, except perhaps the first one, which comes from a
    /// DC block.
    #[inline(always)]
    fn new(coeffs: &'a mut [i32; N], factors: &'a [u16; N], places: &'a [u8; N], shift: u32) -> Self {
        let size = coeffs[0].unsigned_abs() as u64;
        Block { coeffs, factors, places, shift, size }
    }

    /// Chroma DC in 4:2:0 is always in raster order.
    #[inline(always)]
    pub fn put_scanned(&mut self, field: bool, scan: usize, level: i32) {
        const MAP4: [usize; 16] = field_to_zigzag(&FIELD_4X4, &tables::ZIGZAG_4X4);
        const MAP8: [usize; 64] = field_to_zigzag(&FIELD_8X8, &tables::ZIGZAG_8X8);
        let index = match (field, N) {
            (true, 16) => MAP4[scan & 15],
            (true, 64) => MAP8[scan & 63],
            _ => scan,
        };
        self.put(index, level);
    }

    /// Store the level at a position in the scan. §8.5.12.1 and §8.5.13.1 round
    /// for small qP and shift to the left for large ones, which is the same as
    /// one shift to the left and one to the right with rounding.
    #[inline(always)]
    pub fn put(&mut self, scan: usize, level: i32) {
        const { assert!(N.is_power_of_two()) };
        let (scan, bits) = (scan & (N - 1), if N == 64 { 6 } else { 4 });
        let scaled = (level as i64 * self.factors[scan] as i64).wrapping_shl(self.shift);
        let scaled = scaled.wrapping_add(1 << (bits - 1)) >> bits;
        self.size = self.size.wrapping_add(scaled.unsigned_abs());
        self.coeffs[self.places[scan] as usize & (N - 1)] = scaled as i32;
    }

    /// The standard limits coefficients, and what the passes of their transform
    /// give, to 16 bits (§8.5.12, §8.5.13), so a larger number shows that the
    /// stream is damaged. A pass of 4 gives at most the sum of the magnitudes
    /// that go in, and a pass of 8 at most 3/2 of it and 2. After both, this is
    /// the sum of all coefficients, or 9/4 of it and 26. So only blocks with a
    /// large sum are looked at.
    #[inline(always)]
    pub fn finish(self) -> R<()> {
        if self.size > if N == 64 { 14_000 } else { i16::MAX as u64 } {
            return check(self.size, self.coeffs);
        }
        Ok(())
    }
}

/// Follow the transform of a block, and refuse it if a coefficient or a result
/// of a pass exceeds 16 bits.
#[cold]
fn check(size: u64, coeffs: &[i32]) -> R<()> {
    // Above this sum a coefficient has more than 16 bits, or was cut off.
    if size > 64 << 15 || !fit(coeffs) {
        return Err(beyond_16_bits());
    }
    let is_in_range = if let Ok(block) = <&[i32; 16]>::try_from(coeffs) {
        let first = pass4(std::array::from_fn(|r| std::array::from_fn(|c| block[4 * r + c])));
        fit(first.as_flattened()) && fit(pass4::<4>(exchange(first)).as_flattened())
    } else {
        let first = pass8(std::array::from_fn(|r| std::array::from_fn(|c| coeffs[8 * r + c])));
        fit(first.as_flattened()) && fit(pass8::<8>(exchange(first)).as_flattened())
    };
    if !is_in_range {
        return Err(invalid_bitstream("the inverse transform of a block exceeds 16 bits"));
    }
    Ok(())
}

fn fit(numbers: &[i32]) -> bool {
    numbers.iter().all(|&n| i16::try_from(n).is_ok())
}

#[cold]
fn beyond_16_bits() -> crate::PErr {
    invalid_bitstream("a transform coefficient exceeds 16 bits")
}

fn in_16_bits(value: i64) -> R<i32> {
    if i16::try_from(value).is_err() {
        return Err(beyond_16_bits());
    }
    Ok(value as i32)
}

/// The levels of a DC block, which `read` stores, as they are.
fn dc_levels<const N: usize>(places: &[u8; N], read: impl FnOnce(&mut Block<N>) -> R<()>) -> R<[i32; N]> {
    let mut levels = [0; N];
    read(&mut Block { coeffs: &mut levels, factors: &[1; N], places, shift: 4, size: 0 })?;
    if !fit(&levels) {
        return Err(beyond_16_bits());
    }
    Ok(levels)
}

/// The coefficients of one macroblock. All of them are zero, and no block is in
/// use, before its levels are read and after the residual has been added.
pub struct Coefficients {
    /// Four 8x8 blocks, or in each of them four 4x4 blocks.
    luma: [[i32; 64]; 4],
    chroma: [[[i32; 16]; 4]; 2],
    /// The blocks that have a coefficient, and those that have another one than
    /// the first. An 8x8 block uses the bit of its first 4x4 block.
    luma_used: u16,
    luma_ac: u16,
    chroma_used: [u8; 2],
    chroma_ac: [u8; 2],
}

/// Which residual blocks are read, for the scaling list.
#[derive(Clone, Copy)]
pub struct Quantiser {
    pub inter: bool,
    /// QP_Y, and QP_C of Cb and Cr.
    pub qp: [i32; 3],
}

impl Quantiser {
    fn of(&self, component: usize) -> (usize, usize, u32) {
        let qp = self.qp[component] as usize;
        (component + 3 * self.inter as usize, qp % 6, (qp / 6) as u32)
    }
}

impl Coefficients {
    pub fn new() -> Coefficients {
        Coefficients {
            luma: [[0; 64]; 4],
            chroma: [[[0; 16]; 4]; 2],
            luma_used: 0,
            luma_ac: 0,
            chroma_used: [0; 2],
            chroma_ac: [0; 2],
        }
    }

    /// A 4x4 luma block, by its number in decoding order (§6.4.3).
    #[inline(always)]
    pub fn luma4<'a>(&'a mut self, block: usize, scale: &'a LevelScale, q: Quantiser) -> Block<'a, 16> {
        let (list, qm, shift) = q.of(0);
        let coeffs = &mut self.luma[block / 4].as_chunks_mut().0[block % 4];
        Block::new(coeffs, &scale.by4[list][qm], &PLACES_4X4, shift)
    }

    #[inline(always)]
    pub fn luma8<'a>(&'a mut self, block: usize, scale: &'a LevelScale, q: Quantiser) -> Block<'a, 64> {
        let (_, qm, shift) = q.of(0);
        let factors = &scale.by8[q.inter as usize][qm];
        Block::new(&mut self.luma[block], factors, &PLACES_8X8, shift)
    }

    #[inline(always)]
    pub fn chroma<'a>(&'a mut self, c: usize, block: usize, scale: &'a LevelScale, q: Quantiser) -> Block<'a, 16> {
        let (list, qm, shift) = q.of(1 + c);
        Block::new(&mut self.chroma[c][block], &scale.by4[list][qm], &PLACES_4X4, shift)
    }

    /// Say that a 4x4 or 8x8 luma block has levels, and whether one of them is
    /// not at the first position.
    #[inline(always)]
    pub fn use_luma(&mut self, block: usize, ac: bool) {
        self.luma_used |= 1 << block;
        self.luma_ac |= (ac as u16) << block;
    }

    #[inline(always)]
    pub fn use_chroma(&mut self, c: usize, block: usize) {
        self.chroma_used[c] |= 1 << block;
        self.chroma_ac[c] |= 1 << block;
    }

    /// The DC levels of an Intra_16x16 macroblock (§8.5.2, §8.5.10): `read`
    /// stores them, and the result is the first coefficient of each block.
    pub fn luma_dc(&mut self, scale: &LevelScale, q: Quantiser, read: impl FnOnce(&mut Block<16>) -> R<()>) -> R<()> {
        const PLACES: [u8; 16] = exchanged(&tables::ZIGZAG_4X4, 4);
        let levels = dc_levels(&PLACES, read)?;
        let (list, qm, shift) = q.of(0);
        let factor = scale.by4[list][qm][0] as i64;
        for (at, value) in hadamard4x4(levels).into_iter().enumerate() {
            // `at` counts down the columns.
            let block = block_at(at / 4, at % 4);
            let value = in_16_bits((((value as i64 * factor) << shift) + 32) >> 6)?;
            self.luma[block / 4][block % 4 * 16] = value;
            self.luma_used |= ((value != 0) as u16) << block;
        }
        Ok(())
    }

    /// The same for one chroma component (§8.5.4, §8.5.11), without rounding.
    pub fn chroma_dc(
        &mut self,
        c: usize,
        scale: &LevelScale,
        q: Quantiser,
        read: impl FnOnce(&mut Block<4>) -> R<()>,
    ) -> R<()> {
        let levels = dc_levels(&[0, 1, 2, 3], read)?;
        let (list, qm, shift) = q.of(1 + c);
        let factor = scale.by4[list][qm][0] as i64;
        for (block, value) in hadamard2x2(levels).into_iter().enumerate() {
            let value = in_16_bits(((value as i64 * factor) << shift) >> 5)?;
            self.chroma[c][block][0] = value;
            self.chroma_used[c] |= ((value != 0) as u8) << block;
        }
        Ok(())
    }

    /// Add the residual of a 4x4 luma block to the samples that begin at `at`.
    #[inline(always)]
    pub fn add_luma4(&mut self, block: usize, plane: &mut [u8], at: usize, stride: usize) {
        if self.luma_used >> block & 1 != 0 {
            let coeffs = &mut self.luma[block / 4].as_chunks_mut().0[block % 4];
            add4x4(coeffs, self.luma_ac >> block & 1 != 0, plane, at, stride);
        }
    }

    #[inline(always)]
    pub fn add_luma8(&mut self, block: usize, plane: &mut [u8], at: usize, stride: usize) {
        if self.luma_used >> (4 * block) & 1 != 0 {
            add8x8(&mut self.luma[block], self.luma_ac >> (4 * block) & 1 != 0, plane, at, stride);
        }
    }

    /// Add all of the luma residual to the macroblock that begins at `at`.
    pub fn add_luma(&mut self, by8: bool, plane: &mut [u8], at: usize, stride: usize) {
        if self.luma_used == 0 {
            return;
        }
        for q in 0..4 {
            let at = at + q / 2 * 8 * stride + q % 2 * 8;
            if by8 {
                self.add_luma8(q, plane, at, stride);
            } else {
                for s in 0..4 {
                    self.add_luma4(4 * q + s, plane, at + s / 2 * 4 * stride + s % 2 * 4, stride);
                }
            }
        }
    }

    pub fn add_chroma(&mut self, c: usize, plane: &mut [u8], at: usize, stride: usize) {
        if self.chroma_used[c] == 0 {
            return;
        }
        for (b, coeffs) in self.chroma[c].iter_mut().enumerate() {
            if self.chroma_used[c] >> b & 1 != 0 {
                add4x4(coeffs, self.chroma_ac[c] >> b & 1 != 0, plane, at + b / 2 * 4 * stride + b % 2 * 4, stride);
            }
        }
    }

    /// Do without the residual of both chroma components.
    pub fn drop_chroma(&mut self) {
        if self.chroma_used != [0; 2] {
            self.chroma = [[[0; 16]; 4]; 2];
        }
    }

    /// Forget which blocks were in use. Their coefficients are zero again.
    pub fn clear(&mut self) {
        (self.luma_used, self.luma_ac) = (0, 0);
        (self.chroma_used, self.chroma_ac) = ([0; 2], [0; 2]);
    }
}

/// The number in decoding order of the 4x4 luma block in a column and a row.
pub fn block_at(x: usize, y: usize) -> usize {
    y / 2 * 8 + x / 2 * 4 + y % 2 * 2 + x % 2
}

// ---------- transforms ----------

/// Four or eight rows or columns, one number of each. The coefficients have 16
/// bits, so nothing in the transforms exceeds 32 bits, and nothing wraps.
type Lanes<const N: usize> = [i32; N];

#[inline(always)]
fn add<const N: usize>(a: Lanes<N>, b: Lanes<N>) -> Lanes<N> {
    std::array::from_fn(|i| a[i].wrapping_add(b[i]))
}

#[inline(always)]
fn sub<const N: usize>(a: Lanes<N>, b: Lanes<N>) -> Lanes<N> {
    std::array::from_fn(|i| a[i].wrapping_sub(b[i]))
}

#[inline(always)]
fn shr<const BY: u32, const N: usize>(a: Lanes<N>) -> Lanes<N> {
    std::array::from_fn(|i| a[i] >> BY)
}

#[inline(always)]
fn exchange<const N: usize>(a: [Lanes<N>; N]) -> [Lanes<N>; N] {
    std::array::from_fn(|r| std::array::from_fn(|c| a[c][r]))
}

/// One pass of the 4x4 transform (§8.5.12.2).
#[inline(always)]
fn pass4<const N: usize>([d0, d1, d2, d3]: [Lanes<N>; 4]) -> [Lanes<N>; 4] {
    let (e0, e1) = (add(d0, d2), sub(d0, d2));
    let (e2, e3) = (sub(shr::<1, N>(d1), d3), add(d1, shr::<1, N>(d3)));
    [add(e0, e3), add(e1, e2), sub(e1, e2), sub(e0, e3)]
}

/// One pass of the 8x8 transform (§8.5.13.2).
#[inline(always)]
fn pass8<const N: usize>([d0, d1, d2, d3, d4, d5, d6, d7]: [Lanes<N>; 8]) -> [Lanes<N>; 8] {
    let [f0, f2, f4, f6] = {
        let (e0, e2) = (add(d0, d4), sub(d0, d4));
        let (e4, e6) = (sub(shr::<1, N>(d2), d6), add(d2, shr::<1, N>(d6)));
        [add(e0, e6), add(e2, e4), sub(e2, e4), sub(e0, e6)]
    };
    let e1 = sub(sub(d5, d3), add(d7, shr::<1, N>(d7)));
    let e3 = sub(add(d1, d7), add(d3, shr::<1, N>(d3)));
    let e5 = add(sub(d7, d1), add(d5, shr::<1, N>(d5)));
    let e7 = add(add(d3, d5), add(d1, shr::<1, N>(d1)));
    let (f1, f7) = (add(e1, shr::<2, N>(e7)), sub(e7, shr::<2, N>(e1)));
    let (f3, f5) = (add(e3, shr::<2, N>(e5)), sub(shr::<2, N>(e3), e5));
    [add(f0, f7), add(f2, f5), add(f4, f3), add(f6, f1), sub(f6, f1), sub(f4, f3), sub(f2, f5), sub(f0, f7)]
}

/// Add (r + 32) >> 6 to a row of samples.
#[inline(always)]
fn add_row<const N: usize>(row: &mut [u8; N], residual: Lanes<N>) {
    let residual: [i16; N] = std::array::from_fn(|i| {
        (residual[i].wrapping_add(32) >> 6).clamp(i16::MIN as i32, i16::MAX as i32) as i16
    });
    *row = std::array::from_fn(|i| (row[i] as i16).saturating_add(residual[i]).clamp(0, 255) as u8);
}

/// Add rows to the samples that begin at `at`.
#[inline(always)]
fn add_rows<const N: usize>(rows: [Lanes<N>; N], plane: &mut [u8], at: usize, stride: usize) {
    let samples = &mut plane[at..at + (N - 1) * stride + N];
    for (r, residual) in rows.into_iter().enumerate() {
        if let Some(row) = samples[r * stride..].first_chunk_mut() {
            add_row(row, residual);
        }
    }
}

/// Transform a block, add it to the samples that begin at `at`, and clear it.
/// Without `ac` only its first coefficient is not zero.
fn add4x4(coeffs: &mut [i32; 16], ac: bool, plane: &mut [u8], at: usize, stride: usize) {
    if !ac {
        return add_rows([[std::mem::take(&mut coeffs[0]); 4]; 4], plane, at, stride);
    }
    let columns: [Lanes<4>; 4] = std::array::from_fn(|c| std::array::from_fn(|r| coeffs[4 * c + r]));
    *coeffs = [0; 16];
    add_rows(pass4(exchange(pass4(columns))), plane, at, stride);
}

fn add8x8(coeffs: &mut [i32; 64], ac: bool, plane: &mut [u8], at: usize, stride: usize) {
    if !ac {
        return add_rows([[std::mem::take(&mut coeffs[0]); 8]; 8], plane, at, stride);
    }
    let columns: [Lanes<8>; 8] = std::array::from_fn(|c| std::array::from_fn(|r| coeffs[8 * c + r]));
    *coeffs = [0; 64];
    add_rows(pass8(exchange(pass8(columns))), plane, at, stride);
}

/// §8.5.10. The transform is its own transpose, so the result has its rows and
/// columns exchanged if the levels have.
fn hadamard4x4(levels: [i32; 16]) -> [i32; 16] {
    let pass = |m: [i32; 16]| -> [i32; 16] {
        std::array::from_fn(|i| {
            let [a, b, c, d] = std::array::from_fn(|k| m[4 * k + i % 4]);
            [a + b + c + d, a + b - c - d, a - b - c + d, a - b + c - d][i / 4]
        })
    };
    let turned = |m: [i32; 16]| -> [i32; 16] { std::array::from_fn(|i| m[i % 4 * 4 + i / 4]) };
    turned(pass(turned(pass(levels))))
}

/// §8.5.11.1
fn hadamard2x2([a, b, c, d]: [i32; 4]) -> [i32; 4] {
    [a + b + c + d, a - b + c - d, a + b - c - d, a - b - c + d]
}

#[cfg(test)]
impl Coefficients {
    pub fn has_same_levels(&self, other: &Coefficients) -> bool {
        self.luma == other.luma && self.chroma == other.chroma
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_levels_use_the_scaling_weight_at_the_same_raster_position() {
        let lists = ScalingLists {
            l4: [std::array::from_fn(|i| i as u8 + 1); 6],
            l8: [std::array::from_fn(|i| i as u8 + 1); 6],
        };
        let scale = LevelScale::new(&lists);
        let mut coeffs = Coefficients::new();
        let mut four = coeffs.luma4(0, &scale, Quantiser { inter: false, qp: [24; 3] });
        for i in 0..16 {
            four.put_scanned(true, i, i as i32 + 1);
        }
        // Table 8-13 at field scan indices 1 (c10), 2 (c01) and 4 (c30).
        assert_eq!(four.coeffs[1], 2 * 3 * 13);
        assert_eq!(four.coeffs[4], 3 * 2 * 13);
        assert_eq!(four.coeffs[3], 5 * 10 * 13);
        let mut eight = coeffs.luma8(1, &scale, Quantiser { inter: false, qp: [36; 3] });
        for i in 0..64 {
            eight.put_scanned(true, i, i as i32 + 1);
        }
        // Table 8-14, one position from each quarter of the field scan.
        for (i, row, col, weight) in [(2, 2, 0, 4), (19, 7, 1, 37), (38, 0, 6, 28), (52, 0, 7, 29)] {
            let factor = tables::LEVEL_SCALE_8X8[0][row][col] as i32;
            assert_eq!(eight.coeffs[col * 8 + row], (i + 1) * weight * factor);
        }
    }

    /// §8.5 written out for one block at a time, in the words of the standard.
    /// Matrices are stored by rows.
    mod exact {
        use super::tables::*;

        /// normAdjust4x4 and normAdjust8x8 times the weight of the scaling list,
        /// for the position r.
        pub fn scale4(list: &[u8; 16], scan: usize, qp: i32) -> i64 {
            let r = ZIGZAG_4X4[scan];
            let class = match (r / 4 % 2, r % 4 % 2) {
                (0, 0) => 0,
                (1, 1) => 1,
                _ => 2,
            };
            list[scan] as i64 * LEVEL_SCALE_4X4[qp as usize % 6][class] as i64
        }

        pub fn scale8(list: &[u8; 64], scan: usize, qp: i32) -> i64 {
            let r = ZIGZAG_8X8[scan];
            list[scan] as i64 * LEVEL_SCALE_8X8[qp as usize % 6][r / 8][r % 8] as i64
        }

        /// (8-336) and (8-337), and with `least` = 36 instead of 24 (8-356) and (8-357).
        pub fn scaled(level: i32, scale: i64, qp: i32, least: i32) -> i64 {
            let (value, bits) = (level as i64 * scale, least / 6);
            if qp >= least {
                value << (qp / 6 - bits)
            } else {
                (value + (1 << (bits - 1 - qp / 6))) >> (bits - qp / 6)
            }
        }

        pub fn transform4(d: [i64; 4]) -> [i64; 4] {
            let e = [d[0] + d[2], d[0] - d[2], (d[1] >> 1) - d[3], d[1] + (d[3] >> 1)];
            [e[0] + e[3], e[1] + e[2], e[1] - e[2], e[0] - e[3]]
        }

        pub fn transform8(d: [i64; 8]) -> [i64; 8] {
            let e = [
                d[0] + d[4],
                -d[3] + d[5] - d[7] - (d[7] >> 1),
                d[0] - d[4],
                d[1] + d[7] - d[3] - (d[3] >> 1),
                (d[2] >> 1) - d[6],
                -d[1] + d[7] + d[5] + (d[5] >> 1),
                d[2] + (d[6] >> 1),
                d[3] + d[5] + d[1] + (d[1] >> 1),
            ];
            let f = [
                e[0] + e[6],
                e[1] + (e[7] >> 2),
                e[2] + e[4],
                e[3] + (e[5] >> 2),
                e[2] - e[4],
                (e[3] >> 2) - e[5],
                e[0] - e[6],
                e[7] - (e[1] >> 2),
            ];
            [f[0] + f[7], f[2] + f[5], f[4] + f[3], f[6] + f[1], f[6] - f[1], f[4] - f[3], f[2] - f[5], f[0] - f[7]]
        }

        /// Each row, then each column of the result, then the rounding.
        /// None if the standard does not allow the coefficients, because they or
        /// one of the results have more than 16 bits.
        pub fn residual<const N: usize>(d: &[i64], one: impl Fn([i64; N]) -> [i64; N]) -> Option<Vec<i64>> {
            let rows: Vec<[i64; N]> = (0..N).map(|r| one(std::array::from_fn(|c| d[r * N + c]))).collect();
            let columns: Vec<[i64; N]> = (0..N).map(|c| one(std::array::from_fn(|r| rows[r][c]))).collect();
            let fits = |v: &i64| i16::try_from(*v).is_ok();
            let is_allowed = d.iter().chain(rows.iter().flatten()).chain(columns.iter().flatten()).all(fits);
            is_allowed.then(|| (0..N * N).map(|i| (columns[i % N][i / N] + 32) >> 6).collect())
        }
    }

    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) % n
        }

        /// A level that is mostly small, and now and then as large as `most`.
        fn level(&mut self, most: u64) -> i32 {
            let size = [2, 8, most][self.below(8).saturating_sub(5) as usize];
            self.below(2 * size + 1) as i32 - size as i32
        }
    }

    const STRIDE: usize = 24;

    fn random_lists(rng: &mut Rng) -> ScalingLists {
        let most = [0, 3, 255, 255][rng.below(4) as usize];
        let mut weight = |_| if most == 0 { 16 } else { 1 + rng.below(most) as u8 };
        ScalingLists {
            l4: std::array::from_fn(|_| std::array::from_fn(&mut weight)),
            l8: std::array::from_fn(|_| std::array::from_fn(&mut weight)),
        }
    }

    /// The samples after a residual has been added to them.
    fn with(samples: &[u8], at: usize, n: usize, residual: &[i64]) -> Vec<u8> {
        let mut out = samples.to_vec();
        for (i, r) in residual.iter().enumerate() {
            let s = &mut out[at + i / n * STRIDE + i % n];
            *s = (*s as i64 + r).clamp(0, 255) as u8;
        }
        out
    }

    /// Whether the standard allows these coefficients.
    fn is_allowed(d: &[i64]) -> bool {
        d.iter().all(|&d| i16::try_from(d).is_ok())
    }

    /// Without chroma samples nothing adds the chroma residual, so that nothing
    /// else would make its coefficients zero again.
    #[test]
    fn a_dropped_chroma_residual_leaves_no_coefficient() {
        let scale = LevelScale::new(&ScalingLists { l4: [[16; 16]; 6], l8: [[16; 64]; 6] });
        let q = Quantiser { inter: false, qp: [28; 3] };
        for c in 0..2 {
            let mut coeffs = Coefficients::new();
            let dc = |block: &mut Block<4>| {
                (0..4).for_each(|at| block.put(at, at as i32 + 1));
                Ok(())
            };
            coeffs.chroma_dc(c, &scale, q, dc).unwrap();
            coeffs.chroma(c, 2, &scale, q).put(5, -3);
            coeffs.use_chroma(c, 2);
            coeffs.drop_chroma();
            coeffs.clear();
            assert!(coeffs.has_same_levels(&Coefficients::new()));
        }
    }

    /// 4x4 and 8x8 blocks of luma and chroma, for all QP and lists: the samples
    /// are those of the definition, a block is refused exactly if a coefficient or
    /// a result of a pass has more than 16 bits, and nothing stays behind.
    #[test]
    fn blocks_match_the_definition() {
        let mut rng = Rng(0x5eed_0011);
        let (mut added, mut refused) = (0, [0; 2]);
        for round in 0..40_000 {
            let lists = random_lists(&mut rng);
            let scale = LevelScale::new(&lists);
            let qp = std::array::from_fn(|_| rng.below(52) as i32);
            let quantiser = Quantiser { inter: rng.below(2) == 1, qp };
            let kind = round % 3;
            let n = if kind == 1 { 8 } else { 4 };
            let block = rng.below(if n == 8 { 4 } else if kind == 0 { 16 } else { 4 }) as usize;
            let c = rng.below(2) as usize;
            let list = [quantiser.inter as usize * 3, quantiser.inter as usize, quantiser.inter as usize * 3 + 1 + c][kind];

            // The levels by their positions in the scan.
            let mut levels = vec![0; n * n];
            let only_dc = rng.below(4) == 0;
            for _ in 0..=rng.below(if only_dc { 1 } else { n as u64 * 2 }) {
                let at = if only_dc { 0 } else { rng.below((n * n) as u64) as usize };
                levels[at] = rng.level(2000);
            }
            // The first coefficient can come from a DC block.
            let dc = if n == 4 && rng.below(3) == 0 { rng.below(1 << 16) as i32 - (1 << 15) } else { 0 };
            if dc != 0 {
                levels[0] = 0;
            }
            let mut d = vec![0; n * n];
            for (scan, &level) in levels.iter().enumerate() {
                if n == 8 {
                    let factor = exact::scale8(&lists.l8[list], scan, qp[0]);
                    d[tables::ZIGZAG_8X8[scan]] = exact::scaled(level, factor, qp[0], 36);
                } else {
                    let qp = qp[if kind == 0 { 0 } else { 1 + c }];
                    let factor = exact::scale4(&lists.l4[list], scan, qp);
                    d[tables::ZIGZAG_4X4[scan]] = exact::scaled(level, factor, qp, 24);
                }
            }

            d[0] += dc as i64;

            let mut coeffs = Coefficients::new();
            match kind {
                0 => coeffs.luma[block / 4][block % 4 * 16] = dc,
                1 => (),
                _ => coeffs.chroma[c][block][0] = dc,
            }
            let put = |scan: usize| (scan, levels[scan]);
            let used = (0..n * n).filter(|&scan| levels[scan] != 0);
            let is_read = match kind {
                0 => {
                    let mut b = coeffs.luma4(block, &scale, quantiser);
                    used.map(put).for_each(|(scan, level)| b.put(scan, level));
                    b.finish()
                }
                1 => {
                    let mut b = coeffs.luma8(block, &scale, quantiser);
                    used.map(put).for_each(|(scan, level)| b.put(scan, level));
                    b.finish()
                }
                _ => {
                    let mut b = coeffs.chroma(c, block, &scale, quantiser);
                    used.map(put).for_each(|(scan, level)| b.put(scan, level));
                    b.finish()
                }
            };
            let residual = if n == 8 {
                exact::residual::<8>(&d, exact::transform8)
            } else {
                exact::residual::<4>(&d, exact::transform4)
            };
            assert_eq!(is_read.is_ok(), residual.is_some(), "round {round}, {d:?}");
            let Some(residual) = residual else {
                refused[is_allowed(&d) as usize] += 1;
                continue;
            };
            let ac = levels[1..].iter().any(|&level| level != 0);
            let samples: Vec<u8> = (0..STRIDE * 17).map(|_| rng.below(256) as u8).collect();
            let mut got = samples.clone();
            let at = match kind {
                0 => {
                    coeffs.use_luma(block, ac);
                    coeffs.add_luma(false, &mut got, STRIDE + 1, STRIDE);
                    let (x, y) = crate::h264::luma4_pos(block);
                    STRIDE + 1 + 4 * (y * STRIDE + x)
                }
                1 => {
                    coeffs.use_luma(4 * block, ac);
                    coeffs.add_luma(true, &mut got, STRIDE + 1, STRIDE);
                    STRIDE + 1 + 8 * (block / 2 * STRIDE + block % 2)
                }
                _ => {
                    coeffs.use_chroma(c, block);
                    coeffs.add_chroma(1 - c, &mut got, STRIDE + 1, STRIDE);
                    assert!(got == samples);
                    coeffs.add_chroma(c, &mut got, STRIDE + 1, STRIDE);
                    STRIDE + 1 + 4 * (block / 2 * STRIDE + block % 2)
                }
            };
            assert!(got == with(&samples, at, n, &residual), "round {round}, kind {kind}, {levels:?}, QP {qp:?}");
            coeffs.clear();
            assert!(coeffs.has_same_levels(&Coefficients::new()));
            assert_eq!((coeffs.luma_used, coeffs.luma_ac, coeffs.chroma_used, coeffs.chroma_ac), (0, 0, [0; 2], [0; 2]));
            added += 1;
        }
        // Refused because of a coefficient, and because of the transform alone.
        assert!(added > 20_000 && refused[0] > 1000 && refused[1] > 300, "{added} {refused:?}");
    }

    /// Blocks at the limit of 16 bits. The transform backwards, applied to
    /// results of nearly 16 bits, gives coefficients that exceed them in some
    /// places only: in the coefficients, after the first pass, or at the end.
    #[test]
    fn blocks_at_the_limit_match_the_definition() {
        fn round_trip<const N: usize, const NN: usize>(
            one: fn([i64; N]) -> [i64; N],
            shift: u32,
            rng: &mut Rng,
        ) -> [usize; 8] {
            // The columns of the matrix of the transform are orthogonal.
            let columns: [[f64; N]; N] =
                std::array::from_fn(|i| one(std::array::from_fn(|k| 64 * (k == i) as i64)).map(|v| v as f64 / 64.0));
            let backwards = |out: [f64; N]| -> [f64; N] {
                columns.map(|m| {
                    let along: f64 = (0..N).map(|k| m[k] * out[k]).sum();
                    along / m.iter().map(|v| v * v).sum::<f64>()
                })
            };
            // `Block` keeps the coefficients by columns.
            let places: [u8; NN] = std::array::from_fn(|i| (i % N * N + i / N) as u8);
            let mut seen = [0; 8];
            for round in 0..20_000 {
                let size = 26_000.0 + rng.below(8_000) as f64;
                let mut signs = || -> [f64; N] {
                    let is_flat = rng.below(3) == 0;
                    std::array::from_fn(|_| if is_flat || rng.below(2) == 0 { 1.0 } else { -1.0 })
                };
                let (down, across) = (backwards(signs()), backwards(signs()));
                let d: [i32; NN] = std::array::from_fn(|i| (size * down[i / N] * across[i % N]) as i32);

                let exact = d.map(|v| v as i64);
                let rows: [[i64; N]; N] =
                    std::array::from_fn(|r| one(std::array::from_fn(|c| exact[r * N + c])));
                let ends: [[i64; N]; N] = std::array::from_fn(|c| one(std::array::from_fn(|r| rows[r][c])));
                let fits = [is_allowed(&exact), is_allowed(rows.as_flattened()), is_allowed(ends.as_flattened())];
                seen[fits[0] as usize + 2 * fits[1] as usize + 4 * fits[2] as usize] += 1;

                let (mut coeffs, factors) = ([0; NN], [1; NN]);
                let mut b = Block::new(&mut coeffs, &factors, &places, shift);
                d.iter().enumerate().for_each(|(i, &level)| b.put(i, level));
                assert_eq!(b.finish().is_ok(), fits == [true; 3], "round {round}, {fits:?}, {d:?}");
            }
            seen
        }
        let mut rng = Rng(0x5eed_0014);
        for seen in [
            round_trip::<4, 16>(exact::transform4, 4, &mut rng),
            round_trip::<8, 64>(exact::transform8, 6, &mut rng),
        ] {
            // All three fit, and each of them alone does not.
            assert!([7, 6, 5, 3].iter().all(|&k| seen[k] > 20), "{seen:?}");
        }
    }

    /// 2^32 has only zeros in the bits that a coefficient keeps.
    #[test]
    fn a_coefficient_that_is_cut_off_is_refused() {
        let (mut coeffs, factors) = ([0; 16], [256; 16]);
        let mut b = Block::new(&mut coeffs, &factors, &PLACES_4X4, 8);
        b.put(0, 1 << 20);
        assert!(b.coeffs[0] == 0 && b.finish().is_err());
        let (mut coeffs, factors) = ([0; 64], [256; 64]);
        let mut b = Block::new(&mut coeffs, &factors, &PLACES_8X8, 8);
        b.put(0, 1 << 22);
        assert!(b.coeffs[0] == 0 && b.finish().is_err());
    }

    /// The bounds by which `Block::finish` leaves out small blocks. A pass is
    /// linear but for its rounding, so the share of each number that goes in
    /// gives the bound, and the largest results come from numbers with the signs
    /// of these shares.
    #[test]
    fn a_pass_stays_within_its_bound() {
        const LARGE: i32 = 1 << 12;
        fn largest<const N: usize>(pass: fn([Lanes<1>; N]) -> [Lanes<1>; N], rng: &mut Rng) -> (i32, i32) {
            let shares: Vec<[Lanes<1>; N]> = (0..N)
                .map(|i| pass(std::array::from_fn(|k| [if k == i { LARGE } else { 0 }])))
                .collect();
            let share = shares.iter().flatten().map(|v| v[0].abs()).max().unwrap();
            let mut rest = 0;
            for round in 0..20_000 {
                let out = round % N;
                let d: [Lanes<1>; N] = std::array::from_fn(|k| [shares[k][out][0].signum() * rng.below(32) as i32]);
                let sum: i32 = d.iter().map(|v| v[0].abs()).sum();
                let over = pass(d).iter().map(|v| v[0].abs()).max().unwrap() * LARGE - share * sum;
                rest = rest.max((over + LARGE - 1) / LARGE);
            }
            (share, rest)
        }
        let mut rng = Rng(0x5eed_0013);
        assert_eq!(largest(pass4, &mut rng), (LARGE, 0));
        let (share, rest) = largest(pass8, &mut rng);
        assert!(share == LARGE / 2 * 3 && rest <= 2, "{share} {rest}");
    }

    /// The DC blocks of Intra_16x16 (§8.5.10) and of chroma (§8.5.11).
    #[test]
    fn dc_blocks_match_the_definition() {
        let mut rng = Rng(0x5eed_0012);
        let mut refused = 0;
        for round in 0..20_000 {
            let lists = random_lists(&mut rng);
            let scale = LevelScale::new(&lists);
            let quantiser = Quantiser { inter: rng.below(2) == 1, qp: std::array::from_fn(|_| rng.below(52) as i32) };
            let is_luma = round % 2 == 0;
            let most = [2000, 40_000][(rng.below(20) == 0) as usize];
            let (n, c) = (if is_luma { 4 } else { 2 }, rng.below(2) as usize);
            let levels: Vec<i32> = (0..n * n).map(|_| rng.level(most)).collect();
            // f = A c A, with a matrix A of 1 and -1.
            let sign = |i: usize, k: usize| -> i64 {
                if n == 2 {
                    return [[1, 1], [1, -1]][i][k];
                }
                [[1, 1, 1, 1], [1, 1, -1, -1], [1, -1, -1, 1], [1, -1, 1, -1]][i][k]
            };
            let mut raster = vec![0i64; n * n];
            for (scan, &level) in levels.iter().enumerate() {
                raster[if is_luma { tables::ZIGZAG_4X4[scan] } else { scan }] = level as i64;
            }
            let f = |i: usize, j: usize| -> i64 {
                (0..n * n).map(|k| sign(i, k / n) * raster[k] * sign(k % n, j)).sum()
            };
            let qp = quantiser.qp[if is_luma { 0 } else { 1 + c }];
            let list = 3 * quantiser.inter as usize + if is_luma { 0 } else { 1 + c };
            let factor = exact::scale4(&lists.l4[list], 0, qp);
            let want: Vec<i64> = (0..n * n)
                .map(|i| {
                    let f = f(i / n, i % n);
                    if !is_luma {
                        return ((f * factor) << (qp / 6)) >> 5;
                    }
                    if qp >= 36 { (f * factor) << (qp / 6 - 6) } else { (f * factor + (1 << (5 - qp / 6))) >> (6 - qp / 6) }
                })
                .collect();

            let mut coeffs = Coefficients::new();
            let is_read = if is_luma {
                coeffs.luma_dc(&scale, quantiser, |b| {
                    levels.iter().enumerate().for_each(|(scan, &level)| b.put(scan, level));
                    Ok(())
                })
            } else {
                coeffs.chroma_dc(c, &scale, quantiser, |b| {
                    levels.iter().enumerate().for_each(|(scan, &level)| b.put(scan, level));
                    Ok(())
                })
            };
            let is_valid = is_allowed(&want) && levels.iter().all(|&level| i16::try_from(level).is_ok());
            assert_eq!(is_read.is_ok(), is_valid, "round {round}");
            if !is_valid {
                refused += 1;
                continue;
            }
            for (i, &want) in want.iter().enumerate() {
                let (got, used) = if is_luma {
                    let block = block_at(i % 4, i / 4);
                    (coeffs.luma[block / 4][16 * (block % 4)], coeffs.luma_used >> block & 1 != 0)
                } else {
                    (coeffs.chroma[c][i][0], coeffs.chroma_used[c] >> i & 1 != 0)
                };
                assert_eq!((got as i64, used), (want, want != 0), "round {round}, block {i}");
            }
        }
        assert!(refused > 1000 && refused < 15_000, "{refused}");
    }
}

// ---------- proofs (docs/contracts-and-proofs.md) ----------

#[cfg(kani)]
mod proofs {
    use super::*;

    /// For every level, factor and qP, `put` stores what the standard's two
    /// formulas give, unless it needs more than 32 bits, and adds its magnitude
    /// to the sum. `BITS` is qP / 6 where the formulas change over.
    fn scaling<const N: usize, const BITS: u32>(places: &[u8; N]) {
        let (level, factor): (i32, u16) = (kani::any(), kani::any());
        let value = level as i64 * factor as i64;
        // One after the other, because this is easier than any one of them.
        for shift in 0..=8 {
            let of = if shift >= BITS {
                value << (shift - BITS)
            } else {
                (value + (1 << (BITS - 1 - shift))) >> (BITS - shift)
            };
            let (mut coeffs, factors) = ([0; N], [factor; N]);
            let mut b = Block::new(&mut coeffs, &factors, places, shift);
            b.put(0, level);
            assert!(b.coeffs[0] == of as i32);
            assert!(b.size == of.unsigned_abs());
        }
    }

    #[kani::proof]
    #[kani::solver(kissat)]
    fn a_level_of_a_4x4_block_is_scaled_as_the_standard_says() {
        scaling::<16, 4>(&PLACES_4X4);
    }

    #[kani::proof]
    #[kani::solver(kissat)]
    fn a_level_of_an_8x8_block_is_scaled_as_the_standard_says() {
        scaling::<64, 6>(&PLACES_8X8);
    }

    /// Whether the numbers have at most so many bits and a sign.
    fn have_bits<const N: usize>(numbers: &[Lanes<1>; N], bits: u32) -> bool {
        numbers.iter().all(|&[v]| v >= -(1 << bits) && v <= 1 << bits)
    }

    /// A pass of 4 gives what the standard defines, and nothing in it wraps, for
    /// numbers of up to 18 bits and a sign (`check` lets only 16 bits in).
    #[kani::proof]
    fn a_pass_of_four_is_that_of_the_standard() {
        let d: [Lanes<1>; 4] = kani::any();
        kani::assume(have_bits(&d, 18));
        let out = pass4(d);
        let [d0, d1, d2, d3] = d.map(|[v]| v as i64);
        assert!(out[0][0] as i64 == d0 + d2 + d1 + (d3 >> 1));
        assert!(out[1][0] as i64 == d0 - d2 + (d1 >> 1) - d3);
        assert!(out[2][0] as i64 == d0 - d2 - (d1 >> 1) + d3);
        assert!(out[3][0] as i64 == d0 + d2 - d1 - (d3 >> 1));
    }

    /// The results of a pass of 8 need at most three bits more than the numbers
    /// that go in, so nothing wraps.
    #[kani::proof]
    fn a_pass_of_eight_does_not_wrap() {
        let d: [Lanes<1>; 8] = kani::any();
        kani::assume(have_bits(&d, 18));
        assert!(have_bits(&pass8(d), 21));
    }
}
