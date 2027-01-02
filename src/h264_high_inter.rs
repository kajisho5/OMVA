// h264_high_inter.rs — inter prediction for the H.264 decoder:
// motion vector and reference index derivation including P_Skip and the
// spatial / temporal direct modes (ITU-T H.264 8.4.1), and the prediction of a
// macroblock from its motion (8.4.2). h264_high_mc.rs computes the samples.
//
// Interpolation is a per-sample function of position and motion vector,
// so predicting a partition in smaller blocks yields the same samples.

use super::dpb::{RefPic, RefSlot};
use super::mc::{self, Block, Plane, Weights};
use super::{Decoder, MbInfo, MbKind, PredWeightTable};
use crate::{corrupt, io_err, PErr, R};

fn bad(msg: &str) -> PErr {
    corrupt("invalid_bitstream", msg)
}

/// Parsed prediction syntax of one inter macroblock (7.3.5.1 / 7.3.5.2).
pub struct InterMb {
    /// 0 = 16x16, 1 = 16x8, 2 = 8x16, 3 = 8x8 (sub-macroblocks).
    pub shape: u8,
    /// B_Skip or B_Direct_16x16.
    pub direct16: bool,
    pub pskip: bool,
    /// Per partition (shape 3: per sub-macroblock): uses list 0 / list 1.
    pub part_pred: [[bool; 2]; 4],
    /// Per sub-macroblock: 0 = 8x8, 1 = 8x4, 2 = 4x8, 3 = 4x4.
    pub sub_shape: [u8; 4],
    /// Per sub-macroblock: B_Direct_8x8.
    pub sub_direct: [bool; 4],
    /// [list][partition]
    pub ref_idx: [[i8; 4]; 2],
    /// [list][partition][sub-partition][component]
    pub mvd: [[[[i16; 2]; 4]; 4]; 2],
}

impl InterMb {
    pub fn new() -> Self {
        InterMb {
            shape: 0,
            direct16: false,
            pskip: false,
            part_pred: [[false; 2]; 4],
            sub_shape: [0; 4],
            sub_direct: [false; 4],
            ref_idx: [[0; 4]; 2],
            mvd: [[[[0; 2]; 4]; 4]; 2],
        }
    }
}

/// (macroblock shape, prediction of partition 0, prediction of partition 1)
/// for B mb_type 4..=21 (Table 7-14), indexed by (mb_type - 4) / 2; an even
/// mb_type is 16x8, an odd one 8x16. 0 = list 0, 1 = list 1, 2 = both.
const B_PAIR: [(u8, u8); 9] = [(0, 0), (1, 1), (0, 1), (1, 0), (0, 2), (1, 2), (2, 0), (2, 1), (2, 2)];

/// (sub-macroblock shape, prediction) for B sub_mb_type 1..=12 (Table 7-18).
const B_SUB: [(u8, u8); 12] = [
    (0, 0), (0, 1), (0, 2), (1, 0), (2, 0), (1, 1), (2, 1), (1, 2), (2, 2), (3, 0), (3, 1), (3, 2),
];

fn pred_flags(p: u8) -> [bool; 2] {
    [p != 1, p != 0]
}

impl InterMb {
    /// P mb_type 0..=4 (Table 7-13). 3 and 4 (P_8x8, P_8x8ref0) leave the
    /// sub-macroblock types to `set_p_sub`.
    pub fn from_p_type(t: u32) -> InterMb {
        let mut im = InterMb::new();
        im.shape = match t {
            0 => 0,
            1 => 1,
            2 => 2,
            _ => 3,
        };
        for p in 0..4 {
            im.part_pred[p] = [true, false];
        }
        im
    }

    /// B mb_type 0..=22 (Table 7-14). 22 (B_8x8) leaves the sub-macroblock
    /// types to `set_b_sub`.
    pub fn from_b_type(t: u32) -> InterMb {
        let mut im = InterMb::new();
        match t {
            0 => im.direct16 = true,
            1..=3 => im.part_pred[0] = pred_flags((t - 1) as u8),
            4..=21 => {
                im.shape = if t % 2 == 0 { 1 } else { 2 };
                let (a, b) = B_PAIR[((t - 4) / 2) as usize];
                im.part_pred[0] = pred_flags(a);
                im.part_pred[1] = pred_flags(b);
            }
            _ => im.shape = 3,
        }
        im
    }

    /// The B mb_type 0..=22 of which `from_b_type` makes this macroblock.
    #[cfg(test)]
    pub fn b_type(&self) -> u32 {
        let index = |[first, second]: [bool; 2]| if first && second { 2 } else { second as u8 };
        match self.shape {
            _ if self.direct16 => 0,
            0 => 1 + index(self.part_pred[0]) as u32,
            1 | 2 => {
                let pair = (index(self.part_pred[0]), index(self.part_pred[1]));
                let place = B_PAIR.iter().position(|&other| other == pair).unwrap_or(0);
                4 + 2 * place as u32 + (self.shape == 2) as u32
            }
            _ => 22,
        }
    }

    /// P sub_mb_type 0..=3 (Table 7-17).
    pub fn set_p_sub(&mut self, q: usize, t: u32) -> R<()> {
        if t > 3 {
            return Err(bad("invalid sub_mb_type"));
        }
        self.sub_shape[q] = t as u8;
        self.sub_direct[q] = false;
        self.part_pred[q] = [true, false];
        Ok(())
    }

    /// B sub_mb_type 0..=12 (Table 7-18).
    pub fn set_b_sub(&mut self, q: usize, t: u32) -> R<()> {
        if t > 12 {
            return Err(bad("invalid sub_mb_type"));
        }
        if t == 0 {
            self.sub_shape[q] = 0;
            self.sub_direct[q] = true;
            self.part_pred[q] = [false, false];
        } else {
            let (shape, p) = B_SUB[(t - 1) as usize];
            self.sub_shape[q] = shape;
            self.sub_direct[q] = false;
            self.part_pred[q] = pred_flags(p);
        }
        Ok(())
    }

    /// True when no part of the macroblock is predicted in blocks smaller
    /// than 8x8, the condition for transform_size_8x8_flag (7.3.5).
    pub fn allows_8x8_transform(&self, direct_8x8_inference: bool) -> bool {
        if self.direct16 {
            return direct_8x8_inference;
        }
        if self.shape != 3 {
            return true;
        }
        (0..4).all(|q| if self.sub_direct[q] { direct_8x8_inference } else { self.sub_shape[q] == 0 })
    }
}

/// Entropy-coded prediction syntax elements of an inter macroblock. The
/// position arguments are in 4x4-block units inside the macroblock; the
/// `cur` arguments hold what was parsed so far for the current macroblock
/// (reference index -1 / difference 0 where nothing was parsed), which the
/// CABAC context selection needs.
pub trait PredSyntax {
    fn sub_mb_type(&mut self) -> R<u32>;
    fn ref_idx(&mut self, list: usize, x: usize, y: usize, cur: &[[i8; 16]; 2]) -> R<u32>;
    fn mvd(&mut self, list: usize, comp: usize, x: usize, y: usize, cur: &[[[u8; 2]; 16]; 2]) -> R<i32>;
}

/// Parse mb_pred() / sub_mb_pred() of an inter macroblock (7.3.5.1,
/// 7.3.5.2) into `im`. `ref0` is P_8x8ref0: no reference indices are
/// coded. Returns the absolute motion vector differences per 4x4 block
/// (capped at 70), which CABAC uses as context for later macroblocks.
pub fn parse_pred(
    dec: &Decoder,
    im: &mut InterMb,
    ref0: bool,
    syn: &mut dyn PredSyntax,
) -> R<[[[u8; 2]; 16]; 2]> {
    let is_b = dec.slice_kind == super::SliceKind::B;
    if im.shape == 3 {
        for q in 0..4 {
            let t = syn.sub_mb_type()?;
            if is_b {
                im.set_b_sub(q, t)?;
            } else {
                im.set_p_sub(q, t)?;
            }
        }
    }
    let nparts = num_parts(im.shape);
    let uses = |im: &InterMb, p: usize, list: usize| -> bool {
        !(im.shape == 3 && im.sub_direct[p]) && im.part_pred[p][list]
    };

    let mut refc = [[-1i8; 16]; 2];
    for list in 0..2 {
        for p in 0..nparts {
            if !uses(im, p, list) {
                continue;
            }
            let (x, y, w, h) = part_rect(im.shape, p);
            let active = dec.num_ref_idx_active[list];
            let r = if active > 1 && !ref0 {
                let v = syn.ref_idx(list, x, y, &refc)?;
                if v >= active {
                    return Err(bad("ref_idx exceeds the number of active reference pictures"));
                }
                v as i8
            } else {
                0
            };
            im.ref_idx[list][p] = r;
            for by in y..y + h {
                for bx in x..x + w {
                    refc[list][by * 4 + bx] = r;
                }
            }
        }
    }

    let mut mvdc = [[[0u8; 2]; 16]; 2];
    for list in 0..2 {
        for p in 0..nparts {
            if !uses(im, p, list) {
                continue;
            }
            let nsub = if im.shape == 3 { num_subs(im.sub_shape[p]) } else { 1 };
            for sub in 0..nsub {
                let (x, y, w, h) =
                    if im.shape == 3 { sub_rect(p, im.sub_shape[p], sub) } else { part_rect(im.shape, p) };
                let mut abs = [0u8; 2];
                for comp in 0..2 {
                    let v = syn.mvd(list, comp, x, y, &mvdc)?;
                    if v < i16::MIN as i32 || v > i16::MAX as i32 {
                        return Err(bad("motion vector difference out of range"));
                    }
                    im.mvd[list][p][sub][comp] = v as i16;
                    abs[comp] = v.unsigned_abs().min(70) as u8;
                }
                for by in y..y + h {
                    for bx in x..x + w {
                        mvdc[list][by * 4 + bx] = abs;
                    }
                }
            }
        }
    }
    Ok(mvdc)
}

pub fn num_parts(shape: u8) -> usize {
    match shape {
        0 => 1,
        1 | 2 => 2,
        _ => 4,
    }
}

/// Rectangle (x, y, w, h) of a macroblock partition in 4x4-block units.
pub fn part_rect(shape: u8, part: usize) -> (usize, usize, usize, usize) {
    match shape {
        0 => (0, 0, 4, 4),
        1 => (0, part * 2, 4, 2),
        2 => (part * 2, 0, 2, 4),
        _ => ((part % 2) * 2, (part / 2) * 2, 2, 2),
    }
}

pub fn num_subs(sub_shape: u8) -> usize {
    match sub_shape {
        0 => 1,
        1 | 2 => 2,
        _ => 4,
    }
}

/// Rectangle (x, y, w, h) of a sub-macroblock partition in 4x4-block units.
pub fn sub_rect(q: usize, sub_shape: u8, sub: usize) -> (usize, usize, usize, usize) {
    let qx = (q % 2) * 2;
    let qy = (q / 2) * 2;
    match sub_shape {
        0 => (qx, qy, 2, 2),
        1 => (qx, qy + sub, 2, 1),
        2 => (qx + sub, qy, 1, 2),
        _ => (qx + sub % 2, qy + sub / 2, 1, 1),
    }
}

// ---------------------------------------------------------------------
// Motion vector prediction (8.4.1.3)
// ---------------------------------------------------------------------

/// Motion data of the current macroblock for one list, filled in
/// decoding order so that later partitions see earlier ones only.
struct Grid {
    filled: [bool; 16],
    ref_idx: [i8; 16],
    mv: [[i16; 2]; 16],
}

impl Grid {
    fn new() -> Self {
        Grid { filled: [false; 16], ref_idx: [-1; 16], mv: [[0; 2]; 16] }
    }

    fn fill(&mut self, rect: (usize, usize, usize, usize), ref_idx: i8, mv: [i16; 2]) {
        let (x, y, w, h) = rect;
        for by in y..y + h {
            for bx in x..x + w {
                let i = by * 4 + bx;
                self.filled[i] = true;
                self.ref_idx[i] = ref_idx;
                self.mv[i] = mv;
            }
        }
    }
}

/// A neighbouring partition: `ref_idx` is -1 when the neighbour is not
/// available, is intra coded or does not use the list.
#[derive(Clone, Copy)]
struct Nb {
    avail: bool,
    ref_idx: i8,
    mv: [i16; 2],
}

const NB_NONE: Nb = Nb { avail: false, ref_idx: -1, mv: [0, 0] };
const NB_NO_REF: Nb = Nb { avail: true, ref_idx: -1, mv: [0, 0] };

/// Neighbour at 4x4-block position (x, y) relative to the current
/// macroblock (6.4.11.7): x in -1..=4, y in -1..=3.
fn nb(dec: &Decoder, mb_addr: usize, list: usize, x: i32, y: i32, grid: &Grid, diagonal: bool) -> Nb {
    if (0..4).contains(&x) && (0..4).contains(&y) {
        let i = (y * 4 + x) as usize;
        if !grid.filled[i] {
            return NB_NONE;
        }
        return Nb { avail: true, ref_idx: grid.ref_idx[i], mv: grid.mv[i] };
    }
    if y > 3 || (y >= 0 && x > 3) {
        return NB_NONE;
    }
    if dec.mbaff {
        // D adjoins the row above the partition. Selecting the first
        // row of the preceding 4×4 block can change field parity.
        let sy = if diagonal {4*y+3} else {(4*y).max(-1)};
        let Some((m,u,v,field)) = dec.neighbour_info(mb_addr, (4*x).max(-1), sy) else {return NB_NONE;};
        if m.kind != MbKind::Inter {return NB_NO_REF;}
        let mut ref_idx = m.ref_idx[list][v/8*2 + u/8];
        if ref_idx < 0 {return NB_NO_REF;}
        let mut mv = m.mv[list][v/4*4 + u/4];
        // Convert the neighbour into the current block's units (§8.4.1.3).
        if dec.field_mb && !field {
            ref_idx *= 2;
            mv[1] /= 2;
        } else if !dec.field_mb && field {
            ref_idx /= 2;
            mv[1] = mv[1].wrapping_mul(2);
        }
        return Nb { avail:true, ref_idx, mv };
    }
    let dx = if x < 0 {
        -1
    } else if x > 3 {
        1
    } else {
        0
    };
    let dy = if y < 0 { -1 } else { 0 };
    let addr = match dec.neighbour(mb_addr, dx, dy) {
        Some(a) => a,
        None => return NB_NONE,
    };
    let m = &dec.pic.mbs[addr];
    if m.slice_id != dec.slice_id {
        return NB_NONE;
    }
    if m.kind != MbKind::Inter {
        return NB_NO_REF;
    }
    let bx = (x & 3) as usize;
    let by = (y & 3) as usize;
    let r = m.ref_idx[list][(by / 2) * 2 + bx / 2];
    if r < 0 {
        NB_NO_REF
    } else {
        Nb { avail: true, ref_idx: r, mv: m.mv[list][by * 4 + bx] }
    }
}

/// Neighbours A, B and C of a partition; C falls back to D when it is
/// not available (8.4.1.3.2).
fn neighbours(
    dec: &Decoder,
    mb_addr: usize,
    list: usize,
    grid: &Grid,
    x: usize,
    y: usize,
    w: usize,
) -> (Nb, Nb, Nb) {
    let (x, y, w) = (x as i32, y as i32, w as i32);
    let a = nb(dec, mb_addr, list, x - 1, y, grid, false);
    let b = nb(dec, mb_addr, list, x, y - 1, grid, false);
    let mut c = nb(dec, mb_addr, list, x + w, y - 1, grid, false);
    if !c.avail {
        c = nb(dec, mb_addr, list, x - 1, y - 1, grid, true);
    }
    (a, b, c)
}

fn median3(a: i16, b: i16, c: i16) -> i16 {
    let mut v = [a, b, c];
    v.sort_unstable();
    v[1]
}

/// Median motion vector prediction (8.4.1.3.1).
fn median_pred(a: Nb, b: Nb, c: Nb, ref_idx: i8) -> [i16; 2] {
    let (mut b, mut c) = (b, c);
    if !b.avail && !c.avail && a.avail {
        b = a;
        c = a;
    }
    let ma = a.ref_idx == ref_idx;
    let mb = b.ref_idx == ref_idx;
    let mc = c.ref_idx == ref_idx;
    match (ma, mb, mc) {
        (true, false, false) => a.mv,
        (false, true, false) => b.mv,
        (false, false, true) => c.mv,
        _ => [median3(a.mv[0], b.mv[0], c.mv[0]), median3(a.mv[1], b.mv[1], c.mv[1])],
    }
}

/// Motion vector prediction of one partition. `dir`: 0 = median only,
/// 1 = neighbour A first, 2 = neighbour B first, 3 = neighbour C first
/// (the directional rules of 16x8 and 8x16 partitions).
fn predict_mv(
    dec: &Decoder,
    mb_addr: usize,
    list: usize,
    grid: &Grid,
    rect: (usize, usize, usize, usize),
    dir: u8,
    ref_idx: i8,
) -> [i16; 2] {
    let (a, b, c) = neighbours(dec, mb_addr, list, grid, rect.0, rect.1, rect.2);
    match dir {
        1 if a.ref_idx == ref_idx => a.mv,
        2 if b.ref_idx == ref_idx => b.mv,
        3 if c.ref_idx == ref_idx => c.mv,
        _ => median_pred(a, b, c, ref_idx),
    }
}

/// The motion of a P_Skip macroblock (8.4.1.1).
pub fn skip_motion(dec: &Decoder, mb_addr: usize) -> [i16; 2] {
    let (a, b, c) = neighbours(dec, mb_addr, 0, &Grid::new(), 0, 0, 4);
    let zero = |n: Nb| n.ref_idx == 0 && n.mv == [0, 0];
    if !a.avail || !b.avail || zero(a) || zero(b) { [0, 0] } else { median_pred(a, b, c, 0) }
}

/// Which neighbour the prediction of a partition prefers, for `predict_mv`.
fn direction(shape: u8, partition: usize) -> u8 {
    match (shape, partition) {
        (1, 0) => 2,
        (1, _) => 1,
        (2, 0) => 1,
        (2, _) => 3,
        _ => 0,
    }
}

fn add_mv(mvp: [i16; 2], mvd: [i16; 2]) -> R<[i16; 2]> {
    let mut out = [0i16; 2];
    for k in 0..2 {
        let v = mvp[k] as i32 + mvd[k] as i32;
        if v < i16::MIN as i32 || v > i16::MAX as i32 {
            return Err(bad("motion vector out of range"));
        }
        out[k] = v as i16;
    }
    Ok(out)
}

// ---------------------------------------------------------------------
// Direct prediction (8.4.1.2)
// ---------------------------------------------------------------------

struct Motion {
    ref_idx: [[i8; 4]; 2],
    mv: [[[i16; 2]; 16]; 2],
}

fn clip_i64(lo: i64, hi: i64, v: i64) -> i64 {
    v.max(lo).min(hi)
}

/// DistScaleFactor of 8.4.1.2.3, or None when the two reference pictures
/// have the same picture order count.
fn dist_scale_factor(cur_poc: i32, poc0: i32, poc1: i32) -> Option<i64> {
    let td = clip_i64(-128, 127, poc1 as i64 - poc0 as i64);
    if td == 0 {
        return None;
    }
    let tb = clip_i64(-128, 127, cur_poc as i64 - poc0 as i64);
    let tx = (16384 + (td / 2).abs()) / td;
    Some(clip_i64(-1024, 1023, (tb * tx + 32) >> 6))
}

fn ref_slot(dec: &Decoder, list: usize, ref_idx: i8) -> R<&RefSlot> {
    slot_of(&dec.ref_lists, (dec.pic.luma_w, dec.pic.luma_h), list, ref_idx)
}

/// The entry of a reference list, which has to be a picture of the given size.
fn slot_of(lists: &[Vec<Option<RefSlot>>; 2], size: (usize, usize), list: usize, ref_idx: i8) -> R<&RefSlot> {
    if ref_idx < 0 {
        return Err(io_err("backend_failure", "negative reference index reached prediction"));
    }
    let slot = lists[list]
        .get(ref_idx as usize)
        .and_then(|s| s.as_ref())
        .ok_or_else(|| bad("reference index names a picture that is not in the reference state"))?;
    if (slot.pic.luma_w, slot.pic.luma_h) != size {
        return Err(bad("reference picture size differs from the current picture"));
    }
    Ok(slot)
}

/// Corner 4x4 block of an 8x8 quadrant used when direct_8x8_inference_flag
/// is set (8.4.1.2.1).
fn corner_block(q: usize) -> usize {
    let bx = (q % 2) * 3;
    let by = (q / 2) * 3;
    by * 4 + bx
}

fn direct_motion(dec: &Decoder, mb_addr: usize, need: [bool; 4]) -> R<Motion> {
    let mut out = Motion { ref_idx: [[-1; 4]; 2], mv: [[[0; 2]; 16]; 2] };
    let col_slot = ref_slot(dec, 1, 0)?;
    let (x, y) = dec.mb_xy(mb_addr);
    let infer8 = dec.sps.direct_8x8_inference_flag;
    let colocated = |q| col_slot.pic.colocated(x as usize, y as usize, corner_block(q), dec.bottom_field, dec.cur_poc);

    if dec.direct_spatial {
        let grid = Grid::new();
        let mut refs = [-1i8; 2];
        let mut nbs = [(NB_NONE, NB_NONE, NB_NONE); 2];
        for l in 0..2 {
            let (a, b, c) = neighbours(dec, mb_addr, l, &grid, 0, 0, 4);
            nbs[l] = (a, b, c);
            let min_pos = |x: i8, y: i8| if x >= 0 && y >= 0 { x.min(y) } else { x.max(y) };
            refs[l] = min_pos(a.ref_idx, min_pos(b.ref_idx, c.ref_idx));
        }
        if refs[0] < 0 && refs[1] < 0 {
            for q in 0..4 {
                if need[q] {
                    out.ref_idx[0][q] = 0;
                    out.ref_idx[1][q] = 0;
                }
            }
            return Ok(out);
        }
        let mut mvp = [[0i16; 2]; 2];
        for l in 0..2 {
            if refs[l] >= 0 {
                mvp[l] = median_pred(nbs[l].0, nbs[l].1, nbs[l].2, refs[l]);
            }
        }
        let l1_short = !col_slot.long_term;
        for q in 0..4 {
            if !need[q] {
                continue;
            }
            out.ref_idx[0][q] = refs[0];
            out.ref_idx[1][q] = refs[1];
            let (col, corner, _) = colocated(q)?;
            let col_intra = col.kind != MbKind::Inter;
            let cq = corner / 8 * 2 + corner % 4 / 2;
            // colZeroFlag (8.4.1.2.2) depends on the co-located block only.
            // With direct_8x8_inference the four blocks of a quadrant share
            // one co-located block, so it is evaluated once per quadrant.
            let col_zero_at = |cblk: usize| {
                l1_short && !col_intra && {
                    let cl = if col.ref_idx[0][cq] >= 0 { 0 } else { 1 };
                    let mv = col.mv[cl][cblk];
                    col.ref_idx[cl][cq] == 0 && (-1..=1).contains(&mv[0]) && (-1..=1).contains(&mv[1])
                }
            };
            let shared = if infer8 { Some(col_zero_at(corner)) } else { None };
            for s in 0..4 {
                let blk = ((q / 2) * 2 + s / 2) * 4 + (q % 2) * 2 + s % 2;
                let col_zero = match shared {
                    Some(z) => z,
                    None => col_zero_at(blk),
                };
                for l in 0..2 {
                    out.mv[l][blk] = if refs[l] < 0 || (refs[l] == 0 && col_zero) { [0, 0] } else { mvp[l] };
                }
            }
        }
        return Ok(out);
    }

    // Temporal direct (8.4.1.2.3).
    for q in 0..4 {
        if !need[q] {
            continue;
        }
        let (col, corner, scale) = colocated(q)?;
        let col_intra = col.kind != MbKind::Inter;
        let cq = corner / 8 * 2 + corner % 4 / 2;
        let (cl, ref0) = if col_intra {
            (0usize, 0i8)
        } else {
            let cl = if col.ref_idx[0][cq] >= 0 { 0 } else { 1 };
            if col.ref_idx[cl][cq] < 0 {
                return Err(io_err("backend_failure", "co-located block has no motion data"));
            }
            let id = col.ref_id[cl][cq];
            let pos = dec.ref_lists[0]
                .iter()
                .position(|s| s.as_ref().is_some_and(|s| s.pic.maps_reference(id, scale, dec.bottom_field)))
                .ok_or_else(|| {
                    bad("temporal direct: the picture the co-located block refers to is not in list 0")
                })?;
            (cl, pos as i8)
        };
        let slot0 = ref_slot(dec, 0, ref0)?;
        let dsf = if slot0.long_term {
            None
        } else {
            dist_scale_factor(dec.cur_poc, slot0.pic.poc, col_slot.pic.poc)
        };
        out.ref_idx[0][q] = ref0;
        out.ref_idx[1][q] = 0;
        for s in 0..4 {
            let blk = ((q / 2) * 2 + s / 2) * 4 + (q % 2) * 2 + s % 2;
            let cblk = if infer8 { corner } else { blk };
            let mut mv_col = if col_intra { [0, 0] } else { col.mv[cl][cblk] };
            // Equations 8-193 and 8-194. Spatial direct uses the original
            // vector for colZeroFlag, only temporal direct changes units.
            use super::dpb::Vertical;
            match scale {
                Vertical::Same => (),
                Vertical::FrameToField => mv_col[1] /= 2,
                Vertical::FieldToFrame => mv_col[1] = mv_col[1].checked_mul(2)
                    .ok_or_else(|| bad("co-located vertical motion out of range"))?,
            }
            match dsf {
                None => {
                    out.mv[0][blk] = mv_col;
                    out.mv[1][blk] = [0, 0];
                }
                Some(dsf) => {
                    for k in 0..2 {
                        let m0 = (dsf * mv_col[k] as i64 + 128) >> 8;
                        let m1 = m0 - mv_col[k] as i64;
                        if m0 < i16::MIN as i64 || m0 > i16::MAX as i64 || m1 < i16::MIN as i64 || m1 > i16::MAX as i64 {
                            return Err(bad("motion vector out of range"));
                        }
                        out.mv[0][blk][k] = m0 as i16;
                        out.mv[1][blk][k] = m1 as i16;
                    }
                }
            }
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------
// Motion derivation of one macroblock
// ---------------------------------------------------------------------

/// Derive the motion vectors, reference indices and referenced picture
/// identities of an inter macroblock and store them in its MbInfo.
pub fn derive_motion(dec: &mut Decoder, mb_addr: usize, im: &InterMb) -> R<()> {
    let mut mv = [[[0i16; 2]; 16]; 2];
    let mut ref_idx = [[-1i8; 4]; 2];
    let mut direct = [false; 4];

    if im.pskip {
        mv[0] = [skip_motion(dec, mb_addr); 16];
        ref_idx[0] = [0; 4];
    } else {
        let mut need = [false; 4];
        if im.direct16 {
            need = [true; 4];
        } else if im.shape == 3 {
            need = im.sub_direct;
        }
        let dm = if need.iter().any(|&n| n) { Some(direct_motion(dec, mb_addr, need)?) } else { None };
        direct = need;

        for l in 0..2 {
            if im.direct16 {
                if let Some(dm) = &dm {
                    mv[l] = dm.mv[l];
                    ref_idx[l] = dm.ref_idx[l];
                }
                continue;
            }
            let mut grid = Grid::new();
            if im.shape < 3 {
                for p in 0..num_parts(im.shape) {
                    let rect = part_rect(im.shape, p);
                    if !im.part_pred[p][l] {
                        grid.fill(rect, -1, [0, 0]);
                        continue;
                    }
                    let r = im.ref_idx[l][p];
                    let mvp = predict_mv(dec, mb_addr, l, &grid, rect, direction(im.shape, p), r);
                    grid.fill(rect, r, add_mv(mvp, im.mvd[l][p][0])?);
                }
            } else {
                for q in 0..4 {
                    let qrect = sub_rect(q, 0, 0);
                    if im.sub_direct[q] {
                        if let Some(dm) = &dm {
                            for s in 0..4 {
                                let bx = qrect.0 + s % 2;
                                let by = qrect.1 + s / 2;
                                grid.fill((bx, by, 1, 1), dm.ref_idx[l][q], dm.mv[l][by * 4 + bx]);
                            }
                        }
                        continue;
                    }
                    if !im.part_pred[q][l] {
                        grid.fill(qrect, -1, [0, 0]);
                        continue;
                    }
                    let r = im.ref_idx[l][q];
                    for s in 0..num_subs(im.sub_shape[q]) {
                        let rect = sub_rect(q, im.sub_shape[q], s);
                        let mvp = predict_mv(dec, mb_addr, l, &grid, rect, 0, r);
                        grid.fill(rect, r, add_mv(mvp, im.mvd[l][q][s])?);
                    }
                }
            }
            mv[l] = grid.mv;
            for q in 0..4 {
                ref_idx[l][q] = grid.ref_idx[(q / 2) * 8 + (q % 2) * 2];
            }
        }
    }

    // The quadrants of a macroblock mostly share one reference index, so
    // the picture identity is looked up again only when the index changes.
    let mut ref_id = [[-1i32; 4]; 2];
    for l in 0..2 {
        let mut last: (i8, i32) = (-1, -1);
        for q in 0..4 {
            let r = ref_idx[l][q];
            if r >= 0 {
                if r != last.0 {
                    last = (r, ref_slot(dec, l, r)?.pic.id);
                }
                ref_id[l][q] = last.1;
            }
        }
    }

    let m = &mut dec.pic.mbs[mb_addr];
    m.mv = mv;
    m.ref_idx = ref_idx;
    m.ref_id = ref_id;
    m.direct = direct;
    Ok(())
}

// ---------------------------------------------------------------------
// Sample prediction (8.4.2)
// ---------------------------------------------------------------------

/// What the prediction of a macroblock reads besides its motion.
struct Prediction<'a> {
    depth: [u32; 3],
    sub: (usize, usize),
    mono: bool,
    parity: Option<bool>,
    lists: &'a [Vec<Option<RefSlot>>; 2],
    /// Width and height of the current picture, and of every reference.
    size: (usize, usize),
    /// 0 = default, 1 = explicit weights, 2 = implicit weights (8.4.2.3).
    weight_mode: u8,
    table: Option<&'a PredWeightTable>,
    poc: i32,
}

/// The weights of two pictures that follow from their distances in time (8.4.2.3.1). `None` if
/// both are 32 with a logWD of 5, which is the default prediction.
pub fn weights_by_distance(poc: i32, others: [i32; 2]) -> Option<Weights> {
    let w = (dist_scale_factor(poc, others[0], others[1])? >> 2) as i32;
    ((-64..=128).contains(&w) && w != 32).then_some((5, 64 - w, 0, w, 0))
}

/// The pictures and the weights a block is predicted with.
struct Sources<'a> {
    depth: [u32; 3],
    sub: (usize, usize),
    parity: Option<bool>,
    /// The picture of each list in use.
    pics: [Option<&'a RefPic>; 2],
    /// Weights of Y, Cb and Cr where they are not the default prediction.
    weights: [Option<Weights>; 3],
}

impl<'a> Prediction<'a> {
    fn sources(&self, refs: [i8; 2]) -> R<Sources<'a>> {
        if refs[0] < 0 && refs[1] < 0 {
            return Err(io_err("backend_failure", "inter block without a reference"));
        }
        let slot = |l: usize| match refs[l] {
            i8::MIN..0 => Ok(None),
            r => slot_of(self.lists, self.size, l, r).map(Some),
        };
        let slots = [slot(0)?, slot(1)?];
        let weights = match (self.weight_mode, slots) {
            (1, _) => self.explicit_weights(refs)?,
            (2, [Some(a), Some(b)]) if !a.long_term && !b.long_term => [weights_by_distance(self.poc, [a.pic.poc, b.pic.poc]); 3],
            _ => [None; 3],
        };
        Ok(Sources {
            depth: self.depth,
            sub: self.sub,
            parity: self.parity,
            pics: slots.map(|slot| slot.map(|slot| &*slot.pic)),
            weights,
        })
    }

    /// The weights of the slice header for Y, Cb and Cr.
    fn explicit_weights(&self, refs: [i8; 2]) -> R<[Option<Weights>; 3]> {
        let table = self
            .table
            .ok_or_else(|| io_err("backend_failure", "explicit weighted prediction without a weight table"))?;
        let mut weights = [None; 3];
        for (comp, weights) in weights.iter_mut().take(if self.mono { 1 } else { 3 }).enumerate() {
            let log_wd = if comp == 0 { table.luma_log2_denom } else { table.chroma_log2_denom };
            // The entries of the lists in use.
            let mut entries = [None; 2];
            for l in 0..2 {
                if let Ok(r) = usize::try_from(refs[l]) {
                    let entry = match comp {
                        0 => table.luma[l].get(r).copied(),
                        _ => table.chroma[l].get(r).map(|c| c[comp - 1]),
                    };
                    let (w, o) = entry.ok_or_else(|| bad("reference index outside the prediction weight table"))?;
                    entries[l] = Some((w, o << self.depth[comp]));
                }
            }
            // The bi-prediction constraint also counts inferred weights
            // equal to 128 (Eq. 8-298).
            if let [Some((w0, _)), Some((w1, _))] = entries {
                let max_sum = if log_wd == 7 { 127 } else { 128 };
                if !(-128..=max_sum).contains(&(w0 + w1)) {
                    return Err(bad("explicit bi-prediction weight sum out of range"));
                }
            }
            // A weight of 2^logWD without an offset is the default prediction,
            // for one list as well as for both.
            if entries.iter().flatten().all(|&entry| entry == (1 << log_wd, 0)) {
                continue;
            }
            *weights = match entries {
                [Some((w0, o0)), Some((w1, o1))] => Some((log_wd, w0, o0, w1, o1)),
                [one, other] => one.or(other).map(|(w, o)| (log_wd, w, o, 0, 0)),
            };
        }
        Ok(weights)
    }
}

/// A W by W square covers one C by C chroma block in 4:2:0, two
/// stacked C by C blocks in 4:2:2 and a full square in 4:4:4.
/// Full-resolution planes all use the six-tap filter (§8.4.2.2).
fn predict_block<const W: usize, const N: usize, const C: usize, const D: usize>(
    planes: &mut [&mut [u16]; 3],
    (width, height): (usize, usize),
    from: &Sources,
    (x, y): (usize, usize),
    mvs: [[i16; 2]; 2],
) -> R<()> {
    const { assert!(N == W + 5 && C == W / 2 && D == C + 1) };
    for (c, plane) in planes.iter_mut().enumerate() {
        if plane.is_empty() { continue; }
        if c == 0 || from.sub == (1, 1) {
            let sources = from.planes(c, |l| mc::first_luma_row(y as i32, mvs[l], height))?;
            let max = (256 << from.depth[c]) - 1;
            let block = from.block::<W>(c, sources, |p, l| mc::luma::<W, N>(p, x as i32, y as i32, mvs[l], max));
            mc::store(plane, width, x, y, &block);
            continue;
        }
        let sy = from.sub.1;
        // Convert both components to eighths of a chroma sample. Field
        // parity changes chroma location only for 4:2:0 (Table 8-10).
        let mut cmv = mvs.map(|mv| mv.map(i32::from));
        for (mv, pic) in cmv.iter_mut().zip(from.pics) {
            if sy == 1 {
                mv[1] *= 2;
            } else if let (Some(bottom), Some(pic)) = (from.parity, pic) {
                mv[1] += 2 * (i32::from(bottom) - i32::from(pic.bottom_field));
            }
        }
        for j in (y / sy..(y + W) / sy).step_by(C) {
            let sources = from.planes(c, |l| mc::first_chroma_row(j as i32, cmv[l], height / sy))?;
            let block = from.block::<C>(c, sources, |p, l| mc::chroma::<C, D>(p, (x / 2) as i32, j as i32, cmv[l]));
            mc::store(plane, width / 2, x / 2, j, &block);
        }
    }
    Ok(())
}

impl<'a> Sources<'a> {
    /// The samples of component `comp` of both pictures, from the row on that
    /// `first_row` gives for a list.
    #[inline(always)]
    fn planes(&self, comp: usize, first_row: impl Fn(usize) -> usize) -> R<[Option<Plane<'a>>; 2]> {
        let plane = |l: usize| self.pics[l].map(|pic| {
            let row = first_row(l);
            let p = pic.plane(comp, row)?;
            let (sx, sy) = if comp == 0 { (1, 1) } else { self.sub };
            // The largest windows are 16+5 (full) or 8+1 (subsampled).
            let end = (row + if sx == 1 { 21 } else { 9 }).min(p.height);
            if (p.width, p.height) != (pic.luma_w / sx, pic.luma_h / sy)
                || p.first_row > row || row >= end || p.samples.len() < p.width * (end - p.first_row)
            {
                return Err(bad("reference plane incompatible with current picture"));
            }
            Ok(p)
        }).transpose();
        Ok([plane(0)?, plane(1)?])
    }

    /// The prediction of component `comp`, where `predict` gives the samples from
    /// the picture of one list.
    #[inline(always)]
    fn block<const W: usize>(
        &self,
        comp: usize,
        planes: [Option<Plane>; 2],
        predict: impl Fn(Plane, usize) -> Block<W>,
    ) -> Block<W> {
        let weights = self.weights[comp];
        let max = (256 << self.depth[comp]) - 1;
        match planes {
            [Some(a), Some(b)] => mc::combine(&predict(a, 0), &predict(b, 1), weights, max),
            [Some(plane), None] | [None, Some(plane)] => {
                let mut block = predict(plane, usize::from(planes[0].is_none()));
                if let Some((log_wd, w, o, _, _)) = weights {
                    mc::weigh(&mut block, log_wd, w, o, max);
                }
                block
            }
            // `sources` refuses a block without a reference.
            [None, None] => [[0; W]; W],
        }
    }
}

/// Inter sample prediction of a whole macroblock from its stored motion.
pub fn predict_mb(dec: &mut Decoder, mb_addr: usize) -> R<()> {
    let (mbx, mby) = dec.mb_xy(mb_addr);
    let (x, y) = (mbx as usize * 16, mby as usize * 16);
    let size = (dec.pic.luma_w, dec.pic.luma_h);
    let y_depth = dec.sps.bit_depth_luma_minus8;
    let c_depth = dec.sps.bit_depth_chroma_minus8;
    let prediction = Prediction {
        depth: [y_depth, c_depth, c_depth],
        sub: dec.sps.subsampling(),
        mono: dec.sps.chroma_array_type() == 0,
        parity: dec.field_mb.then_some(dec.bottom_field),
        lists: &dec.ref_lists,
        size,
        weight_mode: dec.weight_mode,
        table: dec.pwt.as_ref(),
        poc: dec.cur_poc,
    };
    let MbInfo { mv, ref_idx, .. } = &dec.pic.mbs[mb_addr];
    let planes: &mut [&mut [u16]; 3] = &mut [&mut dec.pic.luma[..], &mut dec.pic.cb[..], &mut dec.pic.cr[..]];

    let uniform = |l: usize| {
        ref_idx[l] == [ref_idx[l][0]; 4] && mv[l].iter().fold(true, |same, v| same & (*v == mv[l][0]))
    };
    if uniform(0) && uniform(1) {
        let from = prediction.sources([ref_idx[0][0], ref_idx[1][0]])?;
        predict_block::<16, 21, 8, 9>(planes, size, &from, (x, y), [mv[0][0], mv[1][0]])?;
        return Ok(());
    }
    for q in 0..4 {
        let from = prediction.sources([ref_idx[0][q], ref_idx[1][q]])?;
        let first = q / 2 * 8 + q % 2 * 2;
        let blocks = [first, first + 1, first + 4, first + 5];
        let at = |b: usize| (x + b % 4 * 4, y + b / 4 * 4);
        if blocks.iter().all(|&b| mv[0][b] == mv[0][first] && mv[1][b] == mv[1][first]) {
            predict_block::<8, 13, 4, 5>(planes, size, &from, at(first), [mv[0][first], mv[1][first]])?;
        } else {
            for b in blocks {
                predict_block::<4, 9, 2, 3>(planes, size, &from, at(b), [mv[0][b], mv[1][b]])?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_of_b_macroblocks_are_found_again() {
        assert!((0..=22).all(|t| InterMb::from_b_type(t).b_type() == t));
    }

    /// This is why `Prediction` leaves out weights of 2^logWD without an
    /// offset.
    #[test]
    fn default_weights_give_the_default_prediction() {
        let every: Block<16> = std::array::from_fn(|j| std::array::from_fn(|i| (16 * j + i) as u16));
        for log_wd in 0..8 {
            let one = 1 << log_wd;
            for p in 0..=255 {
                let same = [[p; 16]; 16];
                let weighted = mc::combine(&same, &every, Some((log_wd, one, 0, one, 0)), 255);
                assert_eq!(weighted, mc::combine(&same, &every, None, 255), "{p} with a logWD of {log_wd}");
            }
            if one < 128 {
                let mut weighted = every;
                mc::weigh(&mut weighted, log_wd, one, 0, 255);
                assert_eq!(weighted, every, "one list with a logWD of {log_wd}");
            }
        }
    }

    #[test]
    fn explicit_offsets_scale_before_averaging() {
        let table = PredWeightTable {
            luma_log2_denom: 2, chroma_log2_denom: 1,
            luma: [vec![(4, -1)], vec![(4, 2)]],
            chroma: [vec![[(2, 0), (2, 1)]], vec![[(2, 0), (2, -4)]]],
        };
        let prediction = Prediction {
            depth: [2, 4, 4], sub: (2, 1), mono: false, parity: None,
            lists: &[Vec::new(), Vec::new()], size: (16, 16),
            weight_mode: 1, table: Some(&table), poc: 0,
        };
        let [y, cb, cr] = prediction.explicit_weights([0, 0]).unwrap();
        assert_eq!(y, Some((2, 4, -4, 4, 8)));
        assert_eq!(cb, None);
        assert_eq!(cr, Some((1, 2, 16, 2, -64)));
        assert_eq!(mc::combine(&[[1000]], &[[1000]], cr, 4095), [[976]]);

        let invalid = PredWeightTable {
            luma_log2_denom: 7, chroma_log2_denom: 0,
            luma: [vec![(128, 0)], vec![(0, 0)]],
            chroma: [Vec::new(), Vec::new()],
        };
        let mono = Prediction { table: Some(&invalid), mono: true, ..prediction };
        assert!(mono.explicit_weights([0, 0]).is_err());
        assert_eq!(mono.explicit_weights([0, -1]).unwrap(), [None; 3]);
    }
}
