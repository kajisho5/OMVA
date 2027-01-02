//! Intra prediction (§8.3) and the reconstruction of a macroblock.

use crate::h264::transform::{block_at, Coefficients};
use crate::h264::{invalid_bitstream, Decoder, MbKind};
use crate::R;

/// Whether samples next to a block may be used for its prediction.
#[derive(Clone, Copy)]
pub struct Near {
    left: bool,
    top: bool,
    corner: bool,
    top_right: bool,
}

impl Near {
    /// Of a macroblock: those of the same slice, and with
    /// constrained_intra_pred_flag only those that are intra (§6.4.9, §8.3.1.2).
    pub fn of(dec: &Decoder, mb_addr: usize) -> Near {
        if dec.mbaff {
            let may = |x,y| dec.neighbour_info(mb_addr,x,y).is_some_and(|(m,_,_,_)|
                !dec.pps.constrained_intra_pred_flag || m.kind != MbKind::Inter);
            return Near {left:may(-1,0),top:may(0,-1),corner:may(-1,-1),top_right:may(16,-1)};
        }
        let may = |dx, dy| {
            dec.neighbour(mb_addr, dx, dy).is_some_and(|other| {
                let other = &dec.pic.mbs[other];
                other.slice_id == dec.slice_id
                    && !(dec.pps.constrained_intra_pred_flag && other.kind == MbKind::Inter)
            })
        };
        Near { left: may(-1, 0), top: may(0, -1), corner: may(-1, -1), top_right: may(1, -1) }
    }

    /// Of the block in column x and row y of the macroblock, which has `width`
    /// blocks in a row. `inside` says whether the block on the top right is
    /// decoded earlier, for a block that is not in the first row.
    pub fn block(&self, (x, y): (usize, usize), width: usize, inside: bool) -> Near {
        let corner = match (x, y) {
            (0, 0) => self.corner,
            (0, _) => self.left,
            (_, 0) => self.top,
            _ => true,
        };
        let top_right = if y > 0 { inside } else if x + 1 < width { self.top } else { self.top_right };
        Near { left: x > 0 || self.left, top: y > 0 || self.top, corner, top_right }
    }

    /// Whether the samples that an Intra_4x4 or Intra_8x8 mode needs are there.
    /// Nothing for a number that is no mode.
    #[inline(always)]
    pub fn allows_square(&self, mode: u8) -> Option<bool> {
        Some(match mode {
            0 | 3 | 7 => self.top,
            1 | 8 => self.left,
            2 => true,
            4..=6 => self.top && self.left && self.corner,
            _ => return None,
        })
    }

    /// The same for an Intra_16x16 mode.
    pub fn allows_16x16(&self, mode: u8) -> Option<bool> {
        Some(match mode {
            0 => self.top,
            1 => self.left,
            2 => true,
            3 => self.top && self.left && self.corner,
            _ => return None,
        })
    }

    /// The same for a chroma mode.
    pub fn allows_chroma(&self, mode: u8) -> Option<bool> {
        Some(match mode {
            0 => true,
            1 => self.left,
            2 => self.top,
            3 => self.top && self.left && self.corner,
            _ => return None,
        })
    }
}

/// Whether the 4x4 block on the top right of the one in column x and row y,
/// which has the number `block`, belongs to the same macroblock and is decoded
/// earlier.
pub fn is_decoded_before(x: usize, y: usize, block: usize) -> bool {
    x < 3 && y > 0 && block_at(x + 1, y - 1) < block
}

/// The prediction modes of the 4x4 or 8x8 blocks of an intra macroblock
/// (§8.3.1.1, §8.3.2.1). `rem` returns rem_intra_pred_mode of the next block in
/// decoding order, or nothing if prev_intra_pred_mode_flag is set.
pub fn intra_modes(dec: &Decoder, mb_addr: usize, by8: bool, mut rem: impl FnMut() -> R<Option<u8>>) -> R<[u8; 16]> {
    ModesBeside::of(dec, mb_addr).each_block(by8, |_, predicted| {
        Ok(match rem()? {
            None => predicted,
            Some(rem) => rem + (rem >= predicted) as u8,
        })
    })
}

/// The prediction modes on the left of a macroblock and above it: 2 for one that
/// has no such modes, and nothing where no macroblock is available.
pub struct ModesBeside {
    left: Option<[u8; 4]>,
    top: Option<[u8; 4]>,
}

impl ModesBeside {
    pub fn of(dec: &Decoder, mb_addr: usize) -> ModesBeside {
        if dec.mbaff {
            let modes = |left:bool| {
                let mut modes = [2;4];
                for (i,v) in modes.iter_mut().enumerate() {
                    let pos = 4*i as i32;
                    let (x,y) = if left {(-1,pos)} else {(pos,-1)};
                    let (m,u,w,_) = dec.neighbour_info(mb_addr,x,y)?;
                    if m.kind == MbKind::INxN { *v = m.intra4_modes[w/4*4+u/4]; }
                    if m.kind == MbKind::Inter && dec.pps.constrained_intra_pred_flag {*v=255;}
                }
                Some(modes)
            };
            return ModesBeside {left:modes(true),top:modes(false)};
        }
        let beside = |dx: i32, dy: i32, at: [usize; 4]| {
            let other = &dec.pic.mbs[dec.neighbour(mb_addr, dx, dy)?];
            match other.kind {
                _ if other.slice_id != dec.slice_id => None,
                MbKind::INxN => Some(at.map(|at| other.intra4_modes[at])),
                MbKind::Inter if dec.pps.constrained_intra_pred_flag => None,
                _ => Some([2; 4]),
            }
        };
        ModesBeside { left: beside(-1, 0, [3, 7, 11, 15]), top: beside(0, -1, [12, 13, 14, 15]) }
    }

    /// The modes of all blocks, in raster order. `mode` states that of a block,
    /// by its number in decoding order and by the mode that is predicted for it.
    #[inline(always)]
    pub fn each_block(&self, by8: bool, mut mode: impl FnMut(usize, u8) -> R<u8>) -> R<[u8; 16]> {
        let mut modes = [2; 16];
        for b in (0..16).step_by(if by8 { 4 } else { 1 }) {
            let (x, y) = crate::h264::luma4_pos(b);
            let left = if x > 0 { Some(modes[4 * y + x - 1]) } else { self.left.map(|left| left[y]) };
            let top = if y > 0 { Some(modes[4 * y + x - 4]) } else { self.top.map(|top| top[x]) };
            let predicted = left.zip(top).map_or(2, |(left, top)| if left==255 || top==255 {2} else {left.min(top)});
            let mode = mode(b, predicted)?;
            modes[4 * y + x] = mode;
            if by8 {
                for at in [4 * y + x + 1, 4 * y + x + 4, 4 * y + x + 5] {
                    modes[at] = mode;
                }
            }
        }
        Ok(modes)
    }
}

#[cold]
fn unavailable(kind: &str) -> crate::PErr {
    invalid_bitstream(&format!("{kind} prediction from samples that are not available"))
}

/// Reconstruct a macroblock whose syntax has been read.
pub fn reconstruct_mb(dec: &mut Decoder, mb_addr: usize, coeffs: &mut Coefficients) -> R<()> {
    let kind = dec.pic.mbs[mb_addr].kind;
    let (x, y) = dec.mb_xy(mb_addr);
    let (stride, c_stride) = (dec.pic.luma_w, dec.pic.luma_w / 2);
    let at = (y as usize * stride + x as usize) * 16;
    let c_at = (y as usize * c_stride + x as usize) * 8;
    let by8 = dec.pic.mbs[mb_addr].use_8x8;
    match kind {
        MbKind::IPcm => return Ok(()),
        MbKind::Inter => {
            crate::h264::inter::predict_mb(dec, mb_addr)?;
            coeffs.add_luma(by8, &mut dec.pic.luma, at, stride);
        }
        _ => {
            let mut near = Near::of(dec, mb_addr);
            let mut sides = [near.left;2];
            if dec.mbaff && !dec.field_mb && dec.pps.constrained_intra_pred_flag {
                // An inter-coded field on either parity removes alternate
                // samples, so no complete left column can be used.
                near.left &= dec.neighbour_info(mb_addr,-1,1).is_some_and(|(m,_,_,_)| m.kind!=MbKind::Inter);
                sides = [near.left;2];
            }
            if dec.mbaff && dec.field_mb && dec.pps.constrained_intra_pred_flag {
                // A field can border two frame macroblocks with different
                // intra availability along its left edge (§8.3).
                sides[1]=dec.neighbour_info(mb_addr,-1,8).is_some_and(|(m,_,_,_)| m.kind!=MbKind::Inter);
                near.left=sides[0] && sides[1];
            }
            let square = |x,y,width,inside| {
                let mut n=near.block((x,y),width,inside);
                if x==0 {
                    n.left=sides[2*y/width];
                    if y>0 {n.corner=sides[(2*y-1)/width];}
                }
                n
            };
            let (mb, luma) = (&dec.pic.mbs[mb_addr], &mut dec.pic.luma);
            if kind == MbKind::I16 {
                predict_16x16(mb.intra16_mode, near, luma, at, stride)?;
                coeffs.add_luma(false, luma, at, stride);
            } else if by8 {
                for q in 0..4 {
                    let (x, y) = (q % 2, q / 2);
                    let at = at + y * 8 * stride + x * 8;
                    let mode = mb.intra4_modes[y * 8 + x * 2];
                    predict_8x8(mode, square(x,y,2,x==0), luma, at, stride)?;
                    coeffs.add_luma8(q, luma, at, stride);
                }
            } else {
                for q in 0..4 {
                    for s in 0..4 {
                        let (x, y) = (q % 2 * 2 + s % 2, q / 2 * 2 + s / 2);
                        let inside = is_decoded_before(x, y, 4 * q + s);
                        let at = at + y * 4 * stride + x * 4;
                        predict_4x4(mb.intra4_modes[y * 4 + x], square(x,y,4,inside), luma, at, stride)?;
                        coeffs.add_luma4(4 * q + s, luma, at, stride);
                    }
                }
            }
            // Also without chroma samples, because it finds damage.
            check_chroma_mode(mb.chroma_mode, near)?;
            if dec.pic.has_chroma() {
                for plane in [&mut dec.pic.cb, &mut dec.pic.cr] {
                    chroma_sides(mb.chroma_mode, near, plane, c_at, c_stride, sides);
                }
            }
        }
    }
    if dec.pic.has_chroma() {
        coeffs.add_chroma(0, &mut dec.pic.cb, c_at, c_stride);
        coeffs.add_chroma(1, &mut dec.pic.cr, c_at, c_stride);
    } else {
        coeffs.drop_chroma();
    }
    coeffs.clear();
    Ok(())
}

// ---------- samples ----------

/// The N samples above the block that begins at `at`.
#[inline(always)]
fn above<const N: usize>(plane: &[u8], at: usize, stride: usize) -> [u8; N] {
    let mut row = [0; N];
    row.copy_from_slice(&plane[at - stride..at - stride + N]);
    row
}

/// The N samples on the left of the block that begins at `at`.
#[inline(always)]
fn left<const N: usize>(plane: &[u8], at: usize, stride: usize) -> [u8; N] {
    let column = &plane[at - 1..at + (N - 1) * stride];
    std::array::from_fn(|r| column[r * stride])
}

/// Write the rows of a block.
#[inline(always)]
fn write<const N: usize>(plane: &mut [u8], at: usize, stride: usize, row: impl Fn(usize) -> [u8; N]) {
    let samples = &mut plane[at..at + (N - 1) * stride + N];
    for r in 0..N {
        samples[r * stride..r * stride + N].copy_from_slice(&row(r));
    }
}

fn sum(samples: &[u8]) -> u32 {
    samples.iter().map(|&s| s as u32).sum()
}

/// The mean of the samples above and on the left, of those that there are, or
/// 128 (§8.3.1.2.3, §8.3.2.2.4, §8.3.3.3).
fn mean<const N: usize>(top: Option<[u8; N]>, left: Option<[u8; N]>) -> u8 {
    let n = N as u32;
    match (top, left) {
        (Some(t), Some(l)) => ((sum(&t) + sum(&l) + n) / (2 * n)) as u8,
        (Some(one), None) | (None, Some(one)) => ((sum(&one) + n / 2) / n) as u8,
        (None, None) => 128,
    }
}

// ---------- Intra_4x4 and Intra_8x8 (§8.3.1.2, §8.3.2.2) ----------

/// The samples around an N x N block in one line of L: up the left side,
/// across the corner at position N + 1, and along the top to the right. The
/// first and the last one are there twice, because the filters at the ends of
/// the line take them so.
type Line<const L: usize> = [u8; L];

/// (a + 2b + c + 2) >> 2 for each sample and its neighbours.
#[inline(always)]
fn three<const L: usize>(line: &Line<L>) -> Line<L> {
    let mut out = [0; L];
    for i in 1..L - 1 {
        out[i] = ((line[i - 1] as u16 + 2 * line[i] as u16 + line[i + 1] as u16 + 2) >> 2) as u8;
    }
    out
}

/// (a + b + 1) >> 1 for each sample and the next one.
#[inline(always)]
fn two<const L: usize>(line: &Line<L>) -> Line<L> {
    let mut out = [0; L];
    for i in 0..L - 1 {
        out[i] = ((line[i] as u16 + line[i + 1] as u16 + 1) >> 1) as u8;
    }
    out
}

/// N samples of a line.
#[inline(always)]
fn part<const N: usize, const L: usize>(line: &Line<L>, from: usize) -> [u8; N] {
    let mut out = [0; N];
    out.copy_from_slice(&line[from..from + N]);
    out
}

/// Collect the line around a block. Samples that are not available are 0, but
/// those on the top right repeat the last one above the block.
#[inline(always)]
fn line_around<const N: usize, const L: usize>(near: Near, plane: &[u8], at: usize, stride: usize) -> Line<L> {
    const { assert!(L >= 3 * N + 3) };
    let corner = N + 1;
    let mut line = [0; L];
    if near.left {
        let left = left::<N>(plane, at, stride);
        for (i, sample) in left.into_iter().enumerate() {
            line[N - i] = sample;
        }
        line[0] = left[N - 1];
    }
    if near.corner {
        line[corner] = plane[at - stride - 1];
    }
    if near.top {
        let top = above::<N>(plane, at, stride);
        let more = if near.top_right { above::<N>(plane, at + N, stride) } else { [top[N - 1]; N] };
        line[corner + 1..corner + 1 + N].copy_from_slice(&top);
        line[corner + 1 + N..corner + 1 + 2 * N].copy_from_slice(&more);
        line[corner + 1 + 2 * N] = more[N - 1];
    }
    line
}

pub fn predict_4x4(mode: u8, near: Near, plane: &mut [u8], at: usize, stride: usize) -> R<()> {
    let line: Line<16> = line_around::<4, 16>(near, plane, at, stride);
    predict_square::<4, 16>("Intra_4x4", mode, near, &line, plane, at, stride)
}

pub fn predict_8x8(mode: u8, near: Near, plane: &mut [u8], at: usize, stride: usize) -> R<()> {
    const CORNER: usize = 9;
    let line: Line<32> = line_around::<8, 32>(near, plane, at, stride);
    // §8.3.2.2.1. Where the corner is missing, the samples next to it are
    // filtered as if it were equal to them.
    let mut filtered = three(&line);
    if !near.corner {
        for (end, next) in [(CORNER - 1, CORNER - 2), (CORNER + 1, CORNER + 2)] {
            filtered[end] = ((3 * line[end] as u16 + line[next] as u16 + 2) >> 2) as u8;
        }
    }
    filtered[0] = filtered[1];
    filtered[CORNER + 17] = filtered[CORNER + 16];
    predict_square::<8, 32>("Intra_8x8", mode, near, &filtered, plane, at, stride)
}

/// The nine modes. Each directional one takes its rows from a line of filtered
/// samples, from a place that moves along with the rows.
#[inline(always)]
fn predict_square<const N: usize, const L: usize>(
    kind: &str,
    mode: u8,
    near: Near,
    line: &Line<L>,
    plane: &mut [u8],
    at: usize,
    stride: usize,
) -> R<()> {
    let corner = N + 1;
    let Some(is_available) = near.allows_square(mode) else {
        return Err(invalid_bitstream(&format!("invalid {kind} prediction mode")));
    };
    if !is_available {
        return Err(unavailable(kind));
    }
    match mode {
        // Vertical, horizontal, DC
        0 => {
            let top = part(line, corner + 1);
            write::<N>(plane, at, stride, |_| top);
        }
        1 => write::<N>(plane, at, stride, |y| [line[N - y]; N]),
        2 => {
            let dc = mean::<N>(near.top.then(|| part(line, corner + 1)), near.left.then(|| part(line, 1)));
            write::<N>(plane, at, stride, |_| [dc; N]);
        }
        // Diagonal down left, diagonal down right
        3 => {
            let three = three(line);
            write::<N>(plane, at, stride, |y| part(&three, corner + 2 + y));
        }
        4 => {
            let three = three(line);
            write::<N>(plane, at, stride, |y| part(&three, corner - y));
        }
        // Vertical right: every second row is the one above it moved to the
        // right, with every second sample of the left side in front.
        5 => {
            let (two, three) = (two(line), three(line));
            write::<N>(plane, at, stride, |y| {
                let mut row = part::<N, L>(if y % 2 == 0 { &two } else { &three }, corner - y / 2);
                for x in 0..y / 2 {
                    row[x] = three[corner + 1 + 2 * x - y];
                }
                row
            });
        }
        // Horizontal down: one line of alternating values, two further in each row
        6 => {
            let (two, three) = (two(line), three(line));
            let mut mixed = [0; L];
            for i in 0..N {
                mixed[2 * i] = two[1 + i];
                mixed[2 * i + 1] = three[2 + i];
            }
            for i in 2..N {
                mixed[2 * N - 2 + i] = three[corner - 1 + i];
            }
            write::<N>(plane, at, stride, |y| part(&mixed, 2 * (N - 1 - y)));
        }
        // Vertical left
        7 => {
            let (two, three) = (two(line), three(line));
            write::<N>(plane, at, stride, |y| {
                if y % 2 == 0 { part(&two, corner + 1 + y / 2) } else { part(&three, corner + 2 + y / 2) }
            });
        }
        // Horizontal up: down the left side, and then its last sample
        _ => {
            let (two, three) = (two(line), three(line));
            let mut mixed = [line[1]; L];
            for i in 0..N - 1 {
                mixed[2 * i] = two[N - 1 - i];
                mixed[2 * i + 1] = three[N - 1 - i];
            }
            write::<N>(plane, at, stride, |y| part(&mixed, 2 * y));
        }
    }
    Ok(())
}

// ---------- Intra_16x16 and chroma (§8.3.3, §8.3.4) ----------

pub fn predict_16x16(mode: u8, near: Near, plane: &mut [u8], at: usize, stride: usize) -> R<()> {
    let Some(is_available) = near.allows_16x16(mode) else {
        return Err(invalid_bitstream("invalid Intra_16x16 prediction mode"));
    };
    if !is_available {
        return Err(unavailable("Intra_16x16"));
    }
    let top = near.top.then(|| above::<16>(plane, at, stride));
    let left = near.left.then(|| left::<16>(plane, at, stride));
    match (mode, top, left) {
        (0, Some(top), _) => write::<16>(plane, at, stride, |_| top),
        (1, _, Some(left)) => write::<16>(plane, at, stride, |y| [left[y]; 16]),
        (3, Some(top), Some(left)) => gradient(top, left, 5, plane, at, stride),
        _ => {
            let dc = mean(top, left);
            write::<16>(plane, at, stride, |_| [dc; 16]);
        }
    }
    Ok(())
}

fn check_chroma_mode(mode: u8, near: Near) -> R<()> {
    let Some(is_available) = near.allows_chroma(mode) else {
        return Err(invalid_bitstream("invalid chroma prediction mode"));
    };
    if !is_available {
        return Err(unavailable("chroma"));
    }
    Ok(())
}

/// The samples of one component, for a mode that `check_chroma_mode` accepts.
pub fn predict_chroma(mode: u8, near: Near, plane: &mut [u8], at: usize, stride: usize) {
    chroma_sides(mode,near,plane,at,stride,[near.left;2]);
}

fn chroma_sides(mode:u8,near:Near,plane:&mut [u8],at:usize,stride:usize,sides:[bool;2]) {
    let top = near.top.then(|| above::<8>(plane, at, stride));
    let left = sides.contains(&true).then(|| left::<8>(plane, at, stride));
    match (mode, top, left) {
        (1, _, Some(left)) => write::<8>(plane, at, stride, |y| [left[y]; 8]),
        (2, Some(top), _) => write::<8>(plane, at, stride, |_| top),
        (3, Some(top), Some(left)) => gradient(top, left, 34, plane, at, stride),
        _ => {
            // A mean for each 4x4 block. The two beside the diagonal take only
            // the side that is nearer to them, if there is one.
            for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let top = top.map(|t| part::<4, 8>(&t, 4 * x));
                let left = left.filter(|_| sides[y]).map(|l| part::<4, 8>(&l, 4 * y));
                let dc = match (x, y) {
                    (1, 0) if top.is_some() => mean(top, None),
                    (0, 1) if left.is_some() => mean(None, left),
                    _ => mean(top, left),
                };
                write::<4>(plane, at + 4 * (y * stride + x), stride, |_| [dc; 4]);
            }
        }
    }
}

/// Plane prediction (§8.3.3.4, §8.3.4.4). `slope` is 5 for a 16x16 block and 34
/// for an 8x8 block.
fn gradient<const N: usize>(top: [u8; N], left: [u8; N], slope: i32, plane: &mut [u8], at: usize, stride: usize) {
    let corner = plane[at - stride - 1] as i32;
    let half = N as i32 / 2;
    let rise = |side: &[u8; N]| {
        let sample = |i: i32| if i < 0 { corner } else { side[i as usize] as i32 };
        let sum: i32 = (0..half).map(|i| (i + 1) * (sample(half + i) - sample(half - 2 - i))).sum();
        (slope * sum + 32) >> 6
    };
    let (b, c) = (rise(&top), rise(&left));
    let a = 16 * (left[N - 1] as i32 + top[N - 1] as i32);
    write::<N>(plane, at, stride, |y| {
        let start = a + c * (y as i32 - (half - 1)) - b * (half - 1) + 16;
        std::array::from_fn(|x| (start.wrapping_add(b.wrapping_mul(x as i32)) >> 5).clamp(0, 255) as u8)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const STRIDE: usize = 40;

    /// The samples p[x, y] around a block (§8.3.1.2), where x or y is -1.
    struct Around<'a> {
        plane: &'a [u8],
        at: usize,
        n: i32,
        near: Near,
        /// §8.3.2.2.1
        filtered: bool,
    }

    impl Around<'_> {
        fn sample(&self, x: i32, y: i32) -> i32 {
            // Those on the top right repeat the last one above the block.
            let x = if x >= self.n && !self.near.top_right { self.n - 1 } else { x };
            self.plane[(self.at as i32 + y * STRIDE as i32 + x) as usize] as i32
        }

        fn p(&self, x: i32, y: i32) -> i32 {
            assert!(x == -1 && y < self.n || y == -1 && x < 2 * self.n, "p[{x}, {y}]");
            if !self.filtered {
                return self.sample(x, y);
            }
            let corner = self.sample(-1, -1);
            if (x, y) == (-1, -1) {
                return (self.sample(0, -1) + 2 * corner + self.sample(-1, 0) + 2) >> 2;
            }
            // Along the top, or down the left side.
            let (i, last) = if y == -1 { (x, 15) } else { (y, 7) };
            let side = |i: i32| if y == -1 { self.sample(i, -1) } else { self.sample(-1, i) };
            match i {
                0 if self.near.corner => (corner + 2 * side(0) + side(1) + 2) >> 2,
                0 => (3 * side(0) + side(1) + 2) >> 2,
                i if i == last => (side(i - 1) + 3 * side(i) + 2) >> 2,
                i => (side(i - 1) + 2 * side(i) + side(i + 1) + 2) >> 2,
            }
        }

        fn mean(&self, top: Option<std::ops::Range<i32>>, left: Option<std::ops::Range<i32>>) -> i32 {
            let samples: Vec<i32> = (top.into_iter().flatten().map(|x| self.p(x, -1)))
                .chain(left.into_iter().flatten().map(|y| self.p(-1, y)))
                .collect();
            let n = samples.len() as i32;
            if n == 0 { 128 } else { (samples.iter().sum::<i32>() + n / 2) / n }
        }

        /// §8.3.1.2.1 to §8.3.1.2.9, and §8.3.2.2.2 to §8.3.2.2.10.
        fn square(&self, mode: u8, x: i32, y: i32) -> i32 {
            let (n, p) = (self.n, |x, y| self.p(x, y));
            let two = |a: i32, b: i32| (a + b + 1) >> 1;
            let three = |a: i32, b: i32, c: i32| (a + 2 * b + c + 2) >> 2;
            match mode {
                0 => p(x, -1),
                1 => p(-1, y),
                2 => self.mean(self.near.top.then_some(0..n), self.near.left.then_some(0..n)),
                3 if x + y == 2 * n - 2 => (p(2 * n - 2, -1) + 3 * p(2 * n - 1, -1) + 2) >> 2,
                3 => three(p(x + y, -1), p(x + y + 1, -1), p(x + y + 2, -1)),
                4 if x > y => {
                    let first = if x - y == 1 { p(-1, -1) } else { p(x - y - 2, -1) };
                    three(first, p(x - y - 1, -1), p(x - y, -1))
                }
                4 if x < y => {
                    let first = if y - x == 1 { p(-1, -1) } else { p(-1, y - x - 2) };
                    three(first, p(-1, y - x - 1), p(-1, y - x))
                }
                4 => three(p(0, -1), p(-1, -1), p(-1, 0)),
                5 => match 2 * x - y {
                    -1 => three(p(-1, 0), p(-1, -1), p(0, -1)),
                    z if z >= 0 && z % 2 == 0 => two(p(x - y / 2 - 1, -1), p(x - y / 2, -1)),
                    z if z >= 0 => three(p(x - y / 2 - 2, -1), p(x - y / 2 - 1, -1), p(x - y / 2, -1)),
                    _ => three(p(-1, y - 2 * x - 1), p(-1, y - 2 * x - 2), p(-1, y - 2 * x - 3)),
                },
                6 => match 2 * y - x {
                    -1 => three(p(-1, 0), p(-1, -1), p(0, -1)),
                    z if z >= 0 && z % 2 == 0 => two(p(-1, y - x / 2 - 1), p(-1, y - x / 2)),
                    z if z >= 0 => three(p(-1, y - x / 2 - 2), p(-1, y - x / 2 - 1), p(-1, y - x / 2)),
                    _ => three(p(x - 2 * y - 1, -1), p(x - 2 * y - 2, -1), p(x - 2 * y - 3, -1)),
                },
                7 if y % 2 == 0 => two(p(x + y / 2, -1), p(x + y / 2 + 1, -1)),
                7 => three(p(x + y / 2, -1), p(x + y / 2 + 1, -1), p(x + y / 2 + 2, -1)),
                _ => match x + 2 * y {
                    z if z > 2 * n - 3 => p(-1, n - 1),
                    z if z == 2 * n - 3 => (p(-1, n - 2) + 3 * p(-1, n - 1) + 2) >> 2,
                    z if z % 2 == 0 => two(p(-1, y + x / 2), p(-1, y + x / 2 + 1)),
                    _ => three(p(-1, y + x / 2), p(-1, y + x / 2 + 1), p(-1, y + x / 2 + 2)),
                },
            }
        }

        /// §8.3.3.4 and §8.3.4.4
        fn plane(&self, slope: i32, x: i32, y: i32) -> i32 {
            let (n, half) = (self.n, self.n / 2);
            let h: i32 = (0..half).map(|i| (i + 1) * (self.p(half + i, -1) - self.p(half - 2 - i, -1))).sum();
            let v: i32 = (0..half).map(|i| (i + 1) * (self.p(-1, half + i) - self.p(-1, half - 2 - i))).sum();
            let (b, c) = ((slope * h + 32) >> 6, (slope * v + 32) >> 6);
            let a = 16 * (self.p(-1, n - 1) + self.p(n - 1, -1));
            ((a + b * (x - (half - 1)) + c * (y - (half - 1)) + 16) >> 5).clamp(0, 255)
        }

        /// §8.3.4.1 to §8.3.4.3: which sides a 4x4 chroma block takes.
        fn chroma_dc(&self, x: i32, y: i32) -> i32 {
            let (bx, by) = (x / 4 * 4, y / 4 * 4);
            let (top, left) = (self.near.top.then_some(bx..bx + 4), self.near.left.then_some(by..by + 4));
            match (bx > 0, by > 0) {
                (true, false) if top.is_some() => self.mean(top, None),
                (true, false) => self.mean(None, left),
                (false, true) if left.is_some() => self.mean(None, left),
                (false, true) => self.mean(top, None),
                _ => self.mean(top, left),
            }
        }
    }

    /// Every mode of every size, for all combinations of neighbours: the samples
    /// are those of the formulas of the standard, nothing outside the block is
    /// touched, and a mode is refused exactly if it needs samples that are not
    /// available.
    #[test]
    fn predictions_match_the_formulas() {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut below = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 20) % n
        };
        let (mut predicted, mut refused) = ([[0; 9]; 4], 0);
        for round in 0..60_000 {
            let kind = round % 4;
            let n = [4, 8, 16, 8][kind];
            let near = Near { left: below(4) > 0, top: below(4) > 0, corner: below(4) > 0, top_right: below(2) > 0 };
            let mode = below(if kind < 2 { 10 } else { 5 }) as u8;
            // Noise, a slope, or only the two extremes.
            let content = below(3);
            let plane: Vec<u8> = (0..STRIDE * 18)
                .map(|i| match content {
                    0 => below(256) as u8,
                    1 => ((i % STRIDE) * 5 + i / STRIDE * 3 + below(4) as usize).min(255) as u8,
                    _ => (below(2) * 255) as u8,
                })
                .collect();
            let at = STRIDE + 1 + below(4) as usize;
            let mut got = plane.clone();
            let result = match kind {
                0 => predict_4x4(mode, near, &mut got, at, STRIDE),
                1 => predict_8x8(mode, near, &mut got, at, STRIDE),
                2 => predict_16x16(mode, near, &mut got, at, STRIDE),
                _ => check_chroma_mode(mode, near).map(|()| predict_chroma(mode, near, &mut got, at, STRIDE)),
            };
            let all = near.left && near.top && near.corner;
            let is_possible = match (kind, mode) {
                (0 | 1, 0 | 3 | 7) | (2, 0) | (3, 2) => near.top,
                (0 | 1, 1 | 8) | (2, 1) | (3, 1) => near.left,
                (0 | 1, 2) | (2, 2) | (3, 0) => true,
                (0 | 1, 4..=6) | (2 | 3, 3) => all,
                _ => false,
            };
            assert_eq!(result.is_ok(), is_possible, "size {n}, mode {mode}");
            let around = Around { plane: &plane, at, n, near, filtered: kind == 1 };
            let mut want = plane.clone();
            if is_possible {
                for (x, y) in (0..n * n).map(|i| (i % n, i / n)) {
                    let sample = match (kind, mode) {
                        (0 | 1, _) => around.square(mode, x, y),
                        (2, 3) => around.plane(5, x, y),
                        (3, 3) => around.plane(34, x, y),
                        (2, _) => around.square(mode, x, y),
                        (_, 0) => around.chroma_dc(x, y),
                        _ => around.square(2 - mode, x, y),
                    };
                    want[at + y as usize * STRIDE + x as usize] = sample as u8;
                }
                predicted[kind][mode as usize] += 1;
            } else {
                refused += 1;
            }
            assert!(got == want, "size {n}, mode {mode}, {:?}", (near.left, near.top, near.corner, near.top_right));
        }
        assert!(predicted[..2].iter().flatten().all(|&n| n > 300) && refused > 5000, "{predicted:?} {refused}");
        assert!(predicted[2..].iter().all(|modes| modes[..4].iter().all(|&n| n > 300)), "{predicted:?}");
    }

    /// Which 4x4 and 8x8 blocks have samples on their top right, inside a
    /// macroblock with all neighbours (§6.4.11.4, §8.3.1.2).
    #[test]
    fn the_top_right_of_a_block_is_decoded_before_it() {
        let all = Near { left: true, top: true, corner: true, top_right: true };
        for b in 0..16 {
            let (x, y) = crate::h264::luma4_pos(b);
            assert_eq!(block_at(x, y), b);
            let near = all.block((x, y), 4, is_decoded_before(x, y, b));
            assert_eq!(near.top_right, ![3, 7, 11, 13, 15].contains(&b), "block {b}");
        }
        // Only the block at a corner of the macroblock uses the one behind it.
        let none = Near { left: false, top: false, corner: true, top_right: true };
        let of = |x, y| {
            let near = none.block((x, y), 2, x == 0);
            (near.left, near.top, near.corner, near.top_right)
        };
        assert_eq!(of(0, 0), (false, false, true, false));
        assert_eq!(of(1, 0), (true, false, false, true));
        assert_eq!(of(0, 1), (false, true, false, true));
        assert_eq!(of(1, 1), (true, true, true, false));
    }
}
