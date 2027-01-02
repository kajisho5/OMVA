//! Intra prediction (§8.3) and the reconstruction of a macroblock.

use super::transform::{block_at, Coefficients};
use super::{invalid_bitstream, Decoder, MbKind};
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
    fn block(&self, (x, y): (usize, usize), width: usize, inside: bool,
        field: bool, sides: [bool;2]) -> Near {
        let corner = match (x, y) {
            (0, 0) => self.corner,
            (0, _) if field => sides[(2*y-1)/width],
            // In a frame macroblock, the row above a block is odd.
            // Its corner can filter the top row even if the even rows
            // to the left are unavailable (equations 8-78, 8-79).
            (0, _) => sides[1],
            (_, 0) => self.top,
            _ => true,
        };
        let top_right = if y > 0 { inside } else if x + 1 < width { self.top } else { self.top_right };
        let left = x > 0 || if field { sides[2*y/width] } else { self.left };
        Near { left, top: y > 0 || self.top, corner, top_right }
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
            let (x, y) = super::luma4_pos(b);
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

/// Reconstruct one macroblock. Field pictures and field-coded MBAFF
/// macroblocks use the same sample layout in their field view.
pub fn reconstruct_mb(dec: &mut Decoder, mb_addr: usize, coeffs: &mut Coefficients) -> R<()> {
    let kind = dec.pic.mbs[mb_addr].kind;
    if kind == MbKind::IPcm { return Ok(()); }
    let inter = kind == MbKind::Inter;
    if inter { super::inter::predict_mb(dec,mb_addr)?; }
    let q = dec.quantiser(inter,dec.pic.mbs[mb_addr].qp);
    let (mx,my) = dec.mb_xy(mb_addr);
    let cat = dec.sps.chroma_array_type();
    let (sw,sh) = dec.sps.subsampling();
    let mut near = Near::of(dec,mb_addr);
    let mut sides = [near.left;2];
    if dec.mbaff && !inter && dec.pps.constrained_intra_pred_flag {
        // The left edge may border two different macroblocks. In a
        // field they split the edge in half, in a frame they alternate.
        let second = if dec.field_mb { 8 } else { 1 };
        sides[1] = dec.neighbour_info(mb_addr,-1,second).is_some_and(|(m,_,_,_)| m.kind!=MbKind::Inter);
        near.left = sides[0] && sides[1];
    }
    let chroma_sides_available = if dec.field_mb { sides } else { [near.left;2] };

    let mb = &dec.pic.mbs[mb_addr];
    let luma_w = dec.pic.luma_w;
    // Validate the syntax even if the caller requested luma alone.
    if !inter && matches!(cat,1|2) { check_chroma_mode(mb.chroma_mode,near)?; }
    for (p,plane) in [&mut dec.pic.luma,&mut dec.pic.cb,&mut dec.pic.cr].into_iter().enumerate() {
        if p != 0 && (cat == 0 || plane.is_empty()) { break; }
        let (w,h,stride,depth) = if p == 0 {
            (16,16,luma_w,q.depth)
        } else {
            (16/sw,16/sh,luma_w/sw,q.chroma_depth)
        };
        let at = my as usize*h*stride + mx as usize*w;
        let subsampled = p != 0 && cat != 3;
        let by8 = mb.use_8x8 && !subsampled;
        let mut residual = coeffs.residual(p,q,by8,subsampled)?;
        if inter {
            residual.add(plane,at,stride,[0,0,w,h],None)?;
        } else if subsampled {
            if h == 8 {
                chroma_sides::<8>(mb.chroma_mode,near,plane,at,stride,chroma_sides_available,depth);
            } else {
                chroma_sides::<16>(mb.chroma_mode,near,plane,at,stride,chroma_sides_available,depth);
            }
            let mode = match mb.chroma_mode { 1 => Some(1), 2 => Some(0), _ => None };
            residual.add(plane,at,stride,[0,0,w,h],mode)?;
        } else if kind == MbKind::I16 {
            predict_16x16(mb.intra16_mode,near,plane,at,stride,depth)?;
            residual.add(plane,at,stride,[0,0,16,16],Some(mb.intra16_mode))?;
        } else {
            // §§8.3.4.5 and 8.5.5 apply each prediction mode separately
            // to all three components of a 4:4:4 macroblock.
            let size = if by8 { 8 } else { 4 };
            let cols = 16/size;
            for b in (0..16).step_by(if by8 { 4 } else { 1 }) {
                let (bx,by) = super::luma4_pos(b);
                let mode = mb.intra4_modes[by*4+bx];
                let (x,y) = (4*bx,4*by);
                let offset = at+y*stride+x;
                let inside = if by8 { x == 0 } else { is_decoded_before(bx,by,b) };
                let n = near.block((x/size,y/size),cols,inside,dec.field_mb,sides);
                if by8 { predict_8x8(mode,n,plane,offset,stride,depth)?; }
                else { predict_4x4(mode,n,plane,offset,stride,depth)?; }
                residual.add(plane,offset,stride,[x,y,size,size],Some(mode))?;
            }
        }
    }
    coeffs.clear();
    Ok(())
}

// ---------- samples ----------

/// The N samples above the block that begins at `at`.
#[inline(always)]
fn above<const N: usize>(plane: &[u16], at: usize, stride: usize) -> [u16; N] {
    let mut row = [0; N];
    row.copy_from_slice(&plane[at - stride..at - stride + N]);
    row
}

/// The N samples on the left of the block that begins at `at`.
#[inline(always)]
fn left<const N: usize>(plane: &[u16], at: usize, stride: usize) -> [u16; N] {
    let column = &plane[at - 1..at + (N - 1) * stride];
    std::array::from_fn(|r| column[r * stride])
}

/// Write the rows of a block.
#[inline(always)]
fn write<const N: usize>(plane: &mut [u16], at: usize, stride: usize, row: impl Fn(usize) -> [u16; N]) {
    let samples = &mut plane[at..at + (N - 1) * stride + N];
    for r in 0..N {
        samples[r * stride..r * stride + N].copy_from_slice(&row(r));
    }
}

fn sum(samples: &[u16]) -> u32 {
    samples.iter().map(|&s| s as u32).sum()
}

/// The mean of the samples above and on the left, of those that there are, or
/// half the sample range (§8.3.1.2.3, §8.3.2.2.4, §8.3.3.3).
fn mean<const N: usize>(top: Option<[u16; N]>, left: Option<[u16; N]>, depth: u32) -> u16 {
    let n = N as u32;
    match (top, left) {
        (Some(t), Some(l)) => ((sum(&t) + sum(&l) + n) / (2 * n)) as u16,
        (Some(one), None) | (None, Some(one)) => ((sum(&one) + n / 2) / n) as u16,
        (None, None) => 1 << (depth - 1),
    }
}

// ---------- Intra_4x4 and Intra_8x8 (§8.3.1.2, §8.3.2.2) ----------

/// The samples around an N x N block in one line of L: up the left side,
/// across the corner at position N + 1, and along the top to the right. The
/// first and the last one are there twice, because the filters at the ends of
/// the line take them so.
type Line<const L: usize> = [u16; L];

/// (a + 2b + c + 2) >> 2 for each sample and its neighbours.
#[inline(always)]
fn three<const L: usize>(line: &Line<L>) -> Line<L> {
    let mut out = [0; L];
    for i in 1..L - 1 {
        out[i] = (line[i - 1] + 2 * line[i] + line[i + 1] + 2) >> 2;
    }
    out
}

/// (a + b + 1) >> 1 for each sample and the next one.
#[inline(always)]
fn two<const L: usize>(line: &Line<L>) -> Line<L> {
    let mut out = [0; L];
    for i in 0..L - 1 {
        out[i] = (line[i] + line[i + 1] + 1) >> 1;
    }
    out
}

/// N samples of a line.
#[inline(always)]
fn part<const N: usize, const L: usize>(line: &Line<L>, from: usize) -> [u16; N] {
    let mut out = [0; N];
    out.copy_from_slice(&line[from..from + N]);
    out
}

/// Collect the line around a block. Samples that are not available are 0, but
/// those on the top right repeat the last one above the block.
#[inline(always)]
fn line_around<const N: usize, const L: usize>(near: Near, plane: &[u16], at: usize, stride: usize) -> Line<L> {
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

fn predict_4x4(mode: u8, near: Near, plane: &mut [u16], at: usize, stride: usize, depth: u32) -> R<()> {
    let line: Line<16> = line_around::<4, 16>(near, plane, at, stride);
    predict_square::<4, 16>(mode, near, &line, plane, at, stride, depth)
}

fn predict_8x8(mode: u8, near: Near, plane: &mut [u16], at: usize, stride: usize, depth: u32) -> R<()> {
    const CORNER: usize = 9;
    let line: Line<32> = line_around::<8, 32>(near, plane, at, stride);
    // §8.3.2.2.1. Where the corner is missing, the samples next to it are
    // filtered as if it were equal to them.
    let mut filtered = three(&line);
    if !near.corner {
        for (end, next) in [(CORNER - 1, CORNER - 2), (CORNER + 1, CORNER + 2)] {
            filtered[end] = (3 * line[end] + line[next] + 2) >> 2;
        }
    }
    filtered[0] = filtered[1];
    filtered[CORNER + 17] = filtered[CORNER + 16];
    predict_square::<8, 32>(mode, near, &filtered, plane, at, stride, depth)
}

/// The nine modes. Each directional one takes its rows from a line of filtered
/// samples, from a place that moves along with the rows.
#[inline(always)]
fn predict_square<const N: usize, const L: usize>(
    mode: u8,
    near: Near,
    line: &Line<L>,
    plane: &mut [u16],
    at: usize,
    stride: usize,
    depth: u32,
) -> R<()> {
    let kind = if N == 4 { "Intra_4x4" } else { "Intra_8x8" };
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
            let dc = mean::<N>(near.top.then(|| part(line, corner + 1)), near.left.then(|| part(line, 1)), depth);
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

fn predict_16x16(mode: u8, near: Near, plane: &mut [u16], at: usize, stride: usize, depth: u32) -> R<()> {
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
        (3, Some(top), Some(left)) => gradient(&top, &left, plane, at, stride, depth),
        _ => {
            let dc = mean(top, left, depth);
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

fn chroma_sides<const H: usize>(mode: u8, near: Near, plane: &mut [u16], at: usize, stride: usize,
    sides: [bool;2], depth: u32) {
    let top = near.top.then(|| above::<8>(plane,at,stride));
    let left = sides.contains(&true).then(|| left::<H>(plane,at,stride));
    match (mode,top,left) {
        (1,_,Some(l)) => {
            for (y,value) in l.into_iter().enumerate() {
                let start = at+y*stride;
                plane[start..start+8].fill(value);
            }
        }
        (2,Some(t),_) => {
            for y in 0..H {
                let start = at+y*stride;
                plane[start..start+8].copy_from_slice(&t);
            }
        }
        (3,Some(t),Some(l)) => gradient(&t,&l,plane,at,stride,depth),
        _ => {
            // §8.3.4.1. The top-right block prefers the samples above
            // it. Every left block below the first prefers its own side.
            for y in 0..H/4 {
                let l = left.filter(|_| sides[8*y/H]).map(|s| part::<4,H>(&s,4*y));
                for x in 0..2 {
                    let t = top.map(|s| part::<4,8>(&s,4*x));
                    let dc = match (x,y) {
                        (1,0) if t.is_some() => mean(t,None,depth),
                        (0,1..) if l.is_some() => mean(None,l,depth),
                        _ => mean(t,l,depth),
                    };
                    write::<4>(plane,at+4*(y*stride+x),stride,|_| [dc;4]);
                }
            }
        }
    }
}

// §§8.3.3.4 and 8.3.4.4. In 4:2:2 the axes have different lengths
// and therefore different multipliers.
fn gradient(top: &[u16], left: &[u16], plane: &mut [u16], at: usize, stride: usize, depth: u32) {
    let corner = i32::from(plane[at-stride-1]);
    let rise = |side: &[u16]| {
        let half = side.len() as i32 / 2;
        let sample = |i: i32| if i < 0 { corner } else { i32::from(side[i as usize]) };
        let sum: i32 = (0..half).map(|i| (i+1)*(sample(half+i)-sample(half-2-i))).sum();
        let multiplier = if half == 4 { 34 } else { 5 };
        (multiplier*sum+32) >> 6
    };
    let (b,c) = (rise(top),rise(left));
    let (w,h) = (top.len(),left.len());
    let a = 16*(i32::from(left[h-1])+i32::from(top[w-1]));
    for y in 0..h {
        let start = at+y*stride;
        for (x,sample) in plane[start..start+w].iter_mut().enumerate() {
            let v = a+b*(x as i32+1-w as i32/2)+c*(y as i32+1-h as i32/2);
            *sample = ((v+16) >> 5).clamp(0,(1 << depth)-1) as u16;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn high_depth_edges() {
        let mut plane = [16383;32*32];
        let near = Near { top:true, left:true, corner:true, top_right:true };
        for mode in 0..9 {
            predict_4x4(mode,near,&mut plane,33,32,14).unwrap();
            predict_8x8(mode,near,&mut plane,33,32,14).unwrap();
            assert_eq!(plane,[16383;32*32]);
        }
        let absent = Near { top:false, left:false, corner:false, top_right:false };
        for depth in 8..=14 {
            predict_16x16(2,absent,&mut plane,0,32,depth).unwrap();
            assert_eq!(plane[15*32+15],1 << (depth-1));
        }
    }

    #[test]
    fn constrained_frame_beside_two_fields() {
        let mb = Near { top:false, left:false, corner:false, top_right:false };
        for odd in [true,false] {
            let near = mb.block((0,1),2,true,false,[!odd,odd]);
            assert!(!near.left);
            let mut plane = [0;17*9];
            plane[0] = 400;
            predict_8x8(0,near,&mut plane,18,17,10).unwrap();
            assert_eq!(plane[18],if odd { 100 } else { 0 });
        }
    }

    #[test]
    fn dc_422_below_the_first_row() {
        let mut plane = [0;16*17];
        let near = Near { top:true, left:true, corner:true, top_right:false };
        plane[1..9].fill(400);
        for y in 0..16 { plane[16*(y+1)] = 1000 + (y/4) as u16 * 20; }
        chroma_sides::<16>(0,near,&mut plane,17,16,[true;2],12);
        for (y,[l,r]) in [[700,400],[1020,710],[1040,720],[1060,730]].into_iter().enumerate() {
            assert_eq!(plane[17+64*y],l);
            assert_eq!(plane[21+64*y],r);
        }
    }
}
