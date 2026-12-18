// h264_inter.rs — inter prediction for the H.264 decoder (frames only):
// motion vector and reference index derivation including P_Skip and the
// spatial / temporal direct modes (ITU-T H.264 8.4.1), fractional sample
// interpolation (8.4.2.2) and weighted sample prediction (8.4.2.3).
//
// Interpolation is a per-sample function of position and motion vector,
// so predicting a partition in smaller blocks yields the same samples.

use crate::h264::dpb::{RefPic, RefSlot};
use crate::h264::{Decoder, MbKind};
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
    let is_b = dec.slice_kind == crate::h264::SliceKind::B;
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
fn nb(dec: &Decoder, mb_addr: usize, list: usize, x: i32, y: i32, grid: &Grid) -> Nb {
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
    let a = nb(dec, mb_addr, list, x - 1, y, grid);
    let b = nb(dec, mb_addr, list, x, y - 1, grid);
    let mut c = nb(dec, mb_addr, list, x + w, y - 1, grid);
    if !c.avail {
        c = nb(dec, mb_addr, list, x - 1, y - 1, grid);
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

fn ref_slot<'a>(dec: &'a Decoder, list: usize, ref_idx: i8) -> R<&'a RefSlot> {
    if ref_idx < 0 {
        return Err(io_err("backend_failure", "negative reference index reached prediction"));
    }
    let slot = dec.ref_lists[list]
        .get(ref_idx as usize)
        .and_then(|s| s.as_ref())
        .ok_or_else(|| bad("reference index names a picture that is not in the reference state"))?;
    if slot.pic.luma_w != dec.pic.luma_w || slot.pic.luma_h != dec.pic.luma_h {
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
    let col = col_slot
        .pic
        .mbs
        .get(mb_addr)
        .ok_or_else(|| bad("co-located picture has no such macroblock"))?;
    let col_intra = col.kind != MbKind::Inter;
    let infer8 = dec.sps.direct_8x8_inference_flag;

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
            // colZeroFlag (8.4.1.2.2) depends on the co-located block only.
            // With direct_8x8_inference the four blocks of a quadrant share
            // one co-located block, so it is evaluated once per quadrant.
            let col_zero_at = |cblk: usize| {
                l1_short && !col_intra && {
                    let cl = if col.ref_idx[0][q] >= 0 { 0 } else { 1 };
                    let mv = col.mv[cl][cblk];
                    col.ref_idx[cl][q] == 0 && (-1..=1).contains(&mv[0]) && (-1..=1).contains(&mv[1])
                }
            };
            let shared = if infer8 { Some(col_zero_at(corner_block(q))) } else { None };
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
        let (cl, ref0) = if col_intra {
            (0usize, 0i8)
        } else {
            let cl = if col.ref_idx[0][q] >= 0 { 0 } else { 1 };
            if col.ref_idx[cl][q] < 0 {
                return Err(io_err("backend_failure", "co-located block has no motion data"));
            }
            let id = col.ref_id[cl][q];
            let pos = dec.ref_lists[0]
                .iter()
                .position(|s| s.as_ref().map_or(false, |s| s.pic.id == id))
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
            let cblk = if infer8 { corner_block(q) } else { blk };
            let mv_col = if col_intra { [0, 0] } else { col.mv[cl][cblk] };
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
        let grid = Grid::new();
        let (a, b, c) = neighbours(dec, mb_addr, 0, &grid, 0, 0, 4);
        let zero = |n: Nb| n.ref_idx == 0 && n.mv == [0, 0];
        let v = if !a.avail || !b.avail || zero(a) || zero(b) { [0, 0] } else { median_pred(a, b, c, 0) };
        mv[0] = [v; 16];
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
                    let dir = match (im.shape, p) {
                        (1, 0) => 2,
                        (1, _) => 1,
                        (2, 0) => 1,
                        (2, _) => 3,
                        _ => 0,
                    };
                    let mvp = predict_mv(dec, mb_addr, l, &grid, rect, dir, r);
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

fn clamp_i32(v: i32, lo: i32, hi: i32) -> i32 {
    v.max(lo).min(hi)
}

fn clip255(v: i32) -> u8 {
    v.max(0).min(255) as u8
}

const WIN: usize = 21;

/// Rounded average of two samples: (a + b + 1) >> 1.
#[inline(always)]
fn avg2(a: u8, b: u8) -> u8 {
    ((a as u16 + b as u16 + 1) >> 1) as u8
}

/// Raw 6-tap filter sum (1, -5, 20, 20, -5, 1) of six 8-bit samples.
/// The result lies in -2550..=10710 and fits an i16.
#[inline(always)]
fn tap6(a: u8, b: u8, c: u8, d: u8, e: u8, f: u8) -> i16 {
    (a as i16 + f as i16) - 5 * (b as i16 + e as i16) + 20 * (c as i16 + d as i16)
}

/// Half-sample value from a raw 6-tap sum: Clip1((v + 16) >> 5).
#[inline(always)]
fn half(v: i16) -> u8 {
    ((v + 16) >> 5).max(0).min(255) as u8
}

/// Raw horizontal 6-tap sums of one window row: out[i] covers row[i..i + 6].
#[inline(always)]
fn hsum<const W: usize>(row: &[u8], out: &mut [i16; W]) {
    let row = &row[..W + 5];
    for i in 0..W {
        out[i] = tap6(row[i], row[i + 1], row[i + 2], row[i + 3], row[i + 4], row[i + 5]);
    }
}

/// Raw vertical 6-tap sums: out[i] covers src[col + i] of six consecutive
/// window rows starting at row `top`.
#[inline(always)]
fn vsum<const W: usize>(src: &[u8], ss: usize, top: usize, col: usize, out: &mut [i16; W]) {
    let r0 = &src[top * ss + col..top * ss + col + W];
    let r1 = &src[(top + 1) * ss + col..(top + 1) * ss + col + W];
    let r2 = &src[(top + 2) * ss + col..(top + 2) * ss + col + W];
    let r3 = &src[(top + 3) * ss + col..(top + 3) * ss + col + W];
    let r4 = &src[(top + 4) * ss + col..(top + 4) * ss + col + W];
    let r5 = &src[(top + 5) * ss + col..(top + 5) * ss + col + W];
    for i in 0..W {
        out[i] = tap6(r0[i], r1[i], r2[i], r3[i], r4[i], r5[i]);
    }
}

/// Luma interpolation of a W x h block from a sample window. `src[0]` is
/// the sample two to the left of and two above the block's integer
/// position, `ss` the window stride; the window holds (W + 5) x (h + 5)
/// samples. Writes W x h samples to `dst` (stride `ds`). The sample at
/// fraction (xf, yf) is the one 8.4.2.2.1 defines; only the intermediate
/// values that fraction needs are computed.
fn luma_block<const W: usize>(src: &[u8], ss: usize, h: usize, xf: usize, yf: usize, dst: &mut [u8], ds: usize) {
    match (xf, yf) {
        (0, 0) => {
            for j in 0..h {
                let s = &src[(j + 2) * ss + 2..(j + 2) * ss + 2 + W];
                dst[j * ds..j * ds + W].copy_from_slice(s);
            }
        }
        (_, 0) => {
            // b, or the average of b with the integer sample left (G) or right (H).
            let mut b1 = [0i16; W];
            for j in 0..h {
                let row = &src[(j + 2) * ss..(j + 2) * ss + W + 5];
                hsum::<W>(row, &mut b1);
                let d = &mut dst[j * ds..j * ds + W];
                if xf == 2 {
                    for i in 0..W {
                        d[i] = half(b1[i]);
                    }
                } else {
                    let g = &row[xf / 2 + 2..xf / 2 + 2 + W];
                    for i in 0..W {
                        d[i] = avg2(g[i], half(b1[i]));
                    }
                }
            }
        }
        (0, _) => {
            // h, or the average of h with the integer sample above (G) or below (M).
            let mut h1 = [0i16; W];
            for j in 0..h {
                vsum::<W>(src, ss, j, 2, &mut h1);
                let d = &mut dst[j * ds..j * ds + W];
                if yf == 2 {
                    for i in 0..W {
                        d[i] = half(h1[i]);
                    }
                } else {
                    let r = j + 2 + yf / 2;
                    let g = &src[r * ss + 2..r * ss + 2 + W];
                    for i in 0..W {
                        d[i] = avg2(g[i], half(h1[i]));
                    }
                }
            }
        }
        (2, _) | (_, 2) => {
            // The centre sample j, alone or averaged with the nearest
            // half sample: b above (yf 1), s below (yf 3), h to the left
            // (xf 1) or m to the right (xf 3).
            let mut b1 = [[0i16; W]; WIN];
            for (r, row) in b1.iter_mut().enumerate().take(h + 5) {
                hsum::<W>(&src[r * ss..r * ss + W + 5], row);
            }
            let mut h1 = [0i16; W];
            for j in 0..h {
                let mut jc = [0u8; W];
                for i in 0..W {
                    let v = (b1[j][i] as i32 + b1[j + 5][i] as i32) - 5 * (b1[j + 1][i] as i32 + b1[j + 4][i] as i32)
                        + 20 * (b1[j + 2][i] as i32 + b1[j + 3][i] as i32);
                    jc[i] = ((v + 512) >> 10).max(0).min(255) as u8;
                }
                let d = &mut dst[j * ds..j * ds + W];
                if xf == 2 && yf == 2 {
                    d.copy_from_slice(&jc);
                } else if xf == 2 {
                    let b = &b1[j + 2 + yf / 2];
                    for i in 0..W {
                        d[i] = avg2(jc[i], half(b[i]));
                    }
                } else {
                    vsum::<W>(src, ss, j, 2 + xf / 2, &mut h1);
                    for i in 0..W {
                        d[i] = avg2(jc[i], half(h1[i]));
                    }
                }
            }
        }
        _ => {
            // Diagonal quarter positions: the average of the nearest
            // horizontal half sample (b or s) and vertical one (h or m).
            let mut b1 = [0i16; W];
            let mut h1 = [0i16; W];
            for j in 0..h {
                let r = j + 2 + yf / 2;
                hsum::<W>(&src[r * ss..r * ss + W + 5], &mut b1);
                vsum::<W>(src, ss, j, 2 + xf / 2, &mut h1);
                let d = &mut dst[j * ds..j * ds + W];
                for i in 0..W {
                    d[i] = avg2(half(b1[i]), half(h1[i]));
                }
            }
        }
    }
}

/// Luma sample interpolation (8.4.2.2.1) of a w x h block whose top-left
/// sample is at (x0, y0). Writes w x h samples to `dst` with stride `ds`.
/// Samples outside the reference picture take the value of the nearest
/// picture sample (8.4.2.2.1, equation 8-229/8-230).
fn mc_luma(pic: &RefPic, x0: i32, y0: i32, w: usize, h: usize, mv: [i16; 2], dst: &mut [u8], ds: usize) {
    let xf = (mv[0] & 3) as usize;
    let yf = (mv[1] & 3) as usize;
    let xi = x0 + (mv[0] as i32 >> 2);
    let yi = y0 + (mv[1] as i32 >> 2);
    let pw = pic.luma_w as i32;
    let ph = pic.luma_h as i32;

    let mut buf;
    let inside = xi >= 2 && yi >= 2 && xi + w as i32 + 3 <= pw && yi + h as i32 + 3 <= ph;
    let (src, ss): (&[u8], usize) = if inside {
        (&pic.luma[(yi - 2) as usize * pic.luma_w + (xi - 2) as usize..], pic.luma_w)
    } else {
        // Window of (w + 5) x (h + 5) samples starting at (xi - 2, yi - 2),
        // with coordinates clamped to the picture.
        buf = [0u8; WIN * WIN];
        let mut xs = [0usize; WIN];
        for (c, x) in xs.iter_mut().enumerate().take(w + 5) {
            *x = clamp_i32(xi - 2 + c as i32, 0, pw - 1) as usize;
        }
        for r in 0..h + 5 {
            let yy = clamp_i32(yi - 2 + r as i32, 0, ph - 1) as usize;
            let row = &pic.luma[yy * pic.luma_w..(yy + 1) * pic.luma_w];
            for c in 0..w + 5 {
                buf[r * WIN + c] = row[xs[c]];
            }
        }
        (&buf[..], WIN)
    };
    match w {
        16 => luma_block::<16>(src, ss, h, xf, yf, dst, ds),
        8 => luma_block::<8>(src, ss, h, xf, yf, dst, ds),
        _ => luma_block::<4>(src, ss, h, xf, yf, dst, ds),
    }
}

/// Bilinear chroma interpolation of a W x h block from a window of
/// (W + 1) x (h + 1) samples (`src[0]` is the block's integer position).
fn chroma_block<const W: usize>(src: &[u8], ss: usize, h: usize, xf: u16, yf: u16, dst: &mut [u8], ds: usize) {
    if xf == 0 && yf == 0 {
        for j in 0..h {
            dst[j * ds..j * ds + W].copy_from_slice(&src[j * ss..j * ss + W]);
        }
        return;
    }
    let (ca, cb, cc, cd) = ((8 - xf) * (8 - yf), xf * (8 - yf), (8 - xf) * yf, xf * yf);
    for j in 0..h {
        let r0 = &src[j * ss..j * ss + W + 1];
        let r1 = &src[(j + 1) * ss..(j + 1) * ss + W + 1];
        let d = &mut dst[j * ds..j * ds + W];
        for i in 0..W {
            d[i] = ((ca * r0[i] as u16 + cb * r0[i + 1] as u16 + cc * r1[i] as u16 + cd * r1[i + 1] as u16 + 32) >> 6) as u8;
        }
    }
}

/// Chroma sample interpolation (8.4.2.2.2) for 4:2:0. Writes w x h
/// samples to `dst` with stride `ds`.
#[allow(clippy::too_many_arguments)]
fn mc_chroma(
    plane: &[u8],
    cw: usize,
    ch: usize,
    x0: i32,
    y0: i32,
    w: usize,
    h: usize,
    mv: [i16; 2],
    dst: &mut [u8],
    ds: usize,
) {
    let xf = (mv[0] & 7) as u16;
    let yf = (mv[1] & 7) as u16;
    let xi = x0 + (mv[0] as i32 >> 3);
    let yi = y0 + (mv[1] as i32 >> 3);
    let (mx, my) = (cw as i32 - 1, ch as i32 - 1);

    let mut buf;
    let inside = xi >= 0 && yi >= 0 && xi + w as i32 <= mx && yi + h as i32 <= my;
    let (src, ss): (&[u8], usize) = if inside {
        (&plane[yi as usize * cw + xi as usize..], cw)
    } else {
        buf = [0u8; 9 * 9];
        for r in 0..h + 1 {
            let yy = clamp_i32(yi + r as i32, 0, my) as usize;
            for c in 0..w + 1 {
                let xx = clamp_i32(xi + c as i32, 0, mx) as usize;
                buf[r * 9 + c] = plane[yy * cw + xx];
            }
        }
        (&buf[..], 9)
    };
    match w {
        8 => chroma_block::<8>(src, ss, h, xf, yf, dst, ds),
        4 => chroma_block::<4>(src, ss, h, xf, yf, dst, ds),
        _ => chroma_block::<2>(src, ss, h, xf, yf, dst, ds),
    }
}

/// Weights of one colour component: (logWD, w0, o0, w1, o1).
type Wt = (u32, i32, i32, i32, i32);

#[inline(always)]
fn weight_uni(p: u8, log_wd: u32, w: i32, o: i32) -> u8 {
    let p = p as i32;
    if log_wd >= 1 {
        clip255(((p * w + (1 << (log_wd - 1))) >> log_wd) + o)
    } else {
        clip255(p * w + o)
    }
}

#[inline(always)]
fn weight_bi(p0: u8, p1: u8, wt: Wt) -> u8 {
    let (log_wd, w0, o0, w1, o1) = wt;
    clip255(((p0 as i32 * w0 + p1 as i32 * w1 + (1 << log_wd)) >> (log_wd + 1)) + ((o0 + o1 + 1) >> 1))
}

/// The luma samples of a w x h block at (x0, y0) displaced by `mv`, as
/// (samples, stride) into the reference plane itself. Only for a
/// whole-sample vector whose block lies inside the picture: there the
/// predicted samples are the reference samples (8.4.2.2.1 with
/// xFracL = yFracL = 0) and no coordinate is clamped.
fn whole_luma(pic: &RefPic, x0: i32, y0: i32, w: usize, h: usize, mv: [i16; 2]) -> Option<(&[u8], usize)> {
    if (mv[0] | mv[1]) & 3 != 0 {
        return None;
    }
    let xi = x0 + (mv[0] as i32 >> 2);
    let yi = y0 + (mv[1] as i32 >> 2);
    if xi < 0 || yi < 0 || xi + w as i32 > pic.luma_w as i32 || yi + h as i32 > pic.luma_h as i32 {
        return None;
    }
    Some((&pic.luma[yi as usize * pic.luma_w + xi as usize..], pic.luma_w))
}

/// The same for a chroma plane of cw x ch samples (8.4.2.2.2 with
/// xFracC = yFracC = 0).
#[allow(clippy::too_many_arguments)]
fn whole_chroma(plane: &[u8], cw: usize, ch: usize, x0: i32, y0: i32, w: usize, h: usize, mv: [i16; 2]) -> Option<(&[u8], usize)> {
    if (mv[0] | mv[1]) & 7 != 0 {
        return None;
    }
    let xi = x0 + (mv[0] as i32 >> 3);
    let yi = y0 + (mv[1] as i32 >> 3);
    if xi < 0 || yi < 0 || xi + w as i32 > cw as i32 || yi + h as i32 > ch as i32 {
        return None;
    }
    Some((&plane[yi as usize * cw + xi as usize..], cw))
}

/// `whole_luma` or `whole_chroma` for colour component `comp` (0 = luma,
/// 1 = Cb, 2 = Cr) of a 4:2:0 picture.
fn whole_block(pic: &RefPic, comp: usize, x0: i32, y0: i32, w: usize, h: usize, mv: [i16; 2]) -> Option<(&[u8], usize)> {
    let (cw, ch) = (pic.luma_w / 2, pic.luma_h / 2);
    match comp {
        0 => whole_luma(pic, x0, y0, w, h, mv),
        1 => whole_chroma(&pic.cb, cw, ch, x0, y0, w, h, mv),
        _ => whole_chroma(&pic.cr, cw, ch, x0, y0, w, h, mv),
    }
}

/// How the samples of the two lists are combined (8.4.2.3).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Blend {
    /// Default: (p0 + p1 + 1) >> 1 (8-455).
    Avg,
    /// Weights (w0, w1) with logWD = 5, no offsets, w0 + w1 = 64 and
    /// both in -64..=128, which is what implicit weighting produces.
    /// p0 * w0 + p1 * w1 + 32 then lies in -16288..=32672, so the whole
    /// of 8-457 fits 16-bit arithmetic.
    Bi16(i16, i16),
    /// Any other weights (8-457).
    Bi(Wt),
}

fn blend_of(wt: Option<Wt>) -> Blend {
    match wt {
        None => Blend::Avg,
        Some((5, w0, 0, w1, 0)) if w0 + w1 == 64 && (-64..=128).contains(&w0) && (-64..=128).contains(&w1) => {
            Blend::Bi16(w0 as i16, w1 as i16)
        }
        Some(wt) => Blend::Bi(wt),
    }
}

/// Copy h rows of W samples.
#[inline(always)]
fn put_rows<const W: usize>(src: &[u8], ss: usize, h: usize, dst: &mut [u8], ds: usize) {
    for j in 0..h {
        dst[j * ds..j * ds + W].copy_from_slice(&src[j * ss..j * ss + W]);
    }
}

/// Weighted prediction from one list (8-453) over h rows of W samples.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn weigh_rows<const W: usize>(src: &[u8], ss: usize, h: usize, log_wd: u32, w: i32, o: i32, dst: &mut [u8], ds: usize) {
    for j in 0..h {
        let s = &src[j * ss..j * ss + W];
        let d = &mut dst[j * ds..j * ds + W];
        for i in 0..W {
            d[i] = weight_uni(s[i], log_wd, w, o);
        }
    }
}

/// Combine the samples of the two lists over h rows of W samples.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn blend_rows<const W: usize>(a: &[u8], sa: usize, b: &[u8], sb: usize, h: usize, blend: Blend, dst: &mut [u8], ds: usize) {
    match blend {
        Blend::Avg => {
            for j in 0..h {
                let (p, q) = (&a[j * sa..j * sa + W], &b[j * sb..j * sb + W]);
                let d = &mut dst[j * ds..j * ds + W];
                for i in 0..W {
                    d[i] = avg2(p[i], q[i]);
                }
            }
        }
        Blend::Bi16(w0, w1) => {
            for j in 0..h {
                let (p, q) = (&a[j * sa..j * sa + W], &b[j * sb..j * sb + W]);
                let d = &mut dst[j * ds..j * ds + W];
                for i in 0..W {
                    let v = (p[i] as i16 * w0 + q[i] as i16 * w1 + 32) >> 6;
                    d[i] = v.max(0).min(255) as u8;
                }
            }
        }
        Blend::Bi(wt) => {
            for j in 0..h {
                let (p, q) = (&a[j * sa..j * sa + W], &b[j * sb..j * sb + W]);
                let d = &mut dst[j * ds..j * ds + W];
                for i in 0..W {
                    d[i] = weight_bi(p[i], q[i], wt);
                }
            }
        }
    }
}

fn put(w: usize, src: &[u8], ss: usize, h: usize, dst: &mut [u8], ds: usize) {
    match w {
        16 => put_rows::<16>(src, ss, h, dst, ds),
        8 => put_rows::<8>(src, ss, h, dst, ds),
        4 => put_rows::<4>(src, ss, h, dst, ds),
        _ => put_rows::<2>(src, ss, h, dst, ds),
    }
}

#[allow(clippy::too_many_arguments)]
fn weigh(bw: usize, src: &[u8], ss: usize, h: usize, log_wd: u32, w: i32, o: i32, dst: &mut [u8], ds: usize) {
    match bw {
        16 => weigh_rows::<16>(src, ss, h, log_wd, w, o, dst, ds),
        8 => weigh_rows::<8>(src, ss, h, log_wd, w, o, dst, ds),
        4 => weigh_rows::<4>(src, ss, h, log_wd, w, o, dst, ds),
        _ => weigh_rows::<2>(src, ss, h, log_wd, w, o, dst, ds),
    }
}

#[allow(clippy::too_many_arguments)]
fn blend(w: usize, a: &[u8], sa: usize, b: &[u8], sb: usize, h: usize, blend: Blend, dst: &mut [u8], ds: usize) {
    match w {
        16 => blend_rows::<16>(a, sa, b, sb, h, blend, dst, ds),
        8 => blend_rows::<8>(a, sa, b, sb, h, blend, dst, ds),
        4 => blend_rows::<4>(a, sa, b, sb, h, blend, dst, ds),
        _ => blend_rows::<2>(a, sa, b, sb, h, blend, dst, ds),
    }
}

/// Predict one block of the current macroblock. (x0, y0) is its luma
/// position in the picture, w x h its luma size (multiples of 4).
fn predict_block(
    dec: &mut Decoder,
    x0: usize,
    y0: usize,
    w: usize,
    h: usize,
    refs: [i8; 2],
    mvs: [[i16; 2]; 2],
) -> R<()> {
    let bi = refs[0] >= 0 && refs[1] >= 0;
    if refs[0] < 0 && refs[1] < 0 {
        return Err(io_err("backend_failure", "inter block without a reference"));
    }
    let single = if refs[0] >= 0 { 0 } else { 1 };
    let (lw, lh) = (dec.pic.luma_w, dec.pic.luma_h);
    let (pic_cw, pic_ch) = (lw / 2, lh / 2);

    // The reference pictures are borrowed from the lists, not cloned:
    // the lists and the current picture are separate parts of the decoder.
    let mut slots: [Option<&RefSlot>; 2] = [None, None];
    for l in 0..2 {
        if refs[l] < 0 {
            continue;
        }
        let slot = dec.ref_lists[l]
            .get(refs[l] as usize)
            .and_then(|s| s.as_ref())
            .ok_or_else(|| bad("reference index names a picture that is not in the reference state"))?;
        if slot.pic.luma_w != lw || slot.pic.luma_h != lh {
            return Err(bad("reference picture size differs from the current picture"));
        }
        slots[l] = Some(slot);
    }

    // Weights per component (0 = luma, 1 = Cb, 2 = Cr); None = default.
    let mut wts: [Option<Wt>; 3] = [None; 3];
    match dec.weight_mode {
        1 => {
            let pwt = dec
                .pwt
                .as_ref()
                .ok_or_else(|| io_err("backend_failure", "explicit weighted prediction without a weight table"))?;
            let get = |l: usize, comp: usize| -> R<(i32, i32)> {
                let r = refs[l] as usize;
                let e = if comp == 0 {
                    pwt.luma[l].get(r).copied()
                } else {
                    pwt.chroma[l].get(r).map(|c| c[comp - 1])
                };
                e.ok_or_else(|| bad("reference index outside the prediction weight table"))
            };
            for comp in 0..3 {
                let log_wd = if comp == 0 { pwt.luma_log2_denom } else { pwt.chroma_log2_denom };
                wts[comp] = Some(if bi {
                    let (w0, o0) = get(0, comp)?;
                    let (w1, o1) = get(1, comp)?;
                    (log_wd, w0, o0, w1, o1)
                } else {
                    let (w0, o0) = get(single, comp)?;
                    (log_wd, w0, o0, 0, 0)
                });
            }
        }
        2 if bi => {
            let (s0, s1) = match (slots[0], slots[1]) {
                (Some(a), Some(b)) => (a, b),
                _ => return Err(io_err("backend_failure", "bi-predicted block lost a reference")),
            };
            let mut w = (32, 32);
            if !s0.long_term && !s1.long_term {
                if let Some(dsf) = dist_scale_factor(dec.cur_poc, s0.pic.poc, s1.pic.poc) {
                    let d = dsf >> 2;
                    if (-64..=128).contains(&d) {
                        w = (64 - d as i32, d as i32);
                    }
                }
            }
            wts = [Some((5, w.0, 0, w.1, 0)); 3];
        }
        _ => {}
    }

    // Weights that reproduce the default prediction are dropped, so the
    // block takes the default path: w = 2^logWD with no offset returns
    // the sample itself (8-453), and equal weights of 2^logWD with no
    // offsets return (p0 + p1 + 1) >> 1 (8-455).
    for wt in wts.iter_mut() {
        if let Some((log_wd, w0, o0, w1, o1)) = *wt {
            let one = 1i32 << log_wd;
            let default = if bi {
                w0 == one && w1 == one && o0 == 0 && o1 == 0
            } else {
                w0 == one && o0 == 0
            };
            if default {
                *wt = None;
            }
        }
    }

    for comp in 0..3 {
        let (bw, bh, px, py, stride) = if comp == 0 {
            (w, h, x0, y0, lw)
        } else {
            (w / 2, h / 2, x0 / 2, y0 / 2, pic_cw)
        };
        let (bx, by) = (px as i32, py as i32);
        let pic_of = |l: usize| -> R<&RefPic> {
            match slots[l] {
                Some(s) => Ok(&s.pic),
                None => Err(io_err("backend_failure", "inter block lost a reference")),
            }
        };
        // The samples of list `l` where they can be read straight from
        // the reference plane.
        let whole = |pic, l: usize| whole_block(pic, comp, bx, by, bw, bh, mvs[l]);
        // Interpolated samples of list `l`, written to `out` with stride `os`.
        let interp = |pic: &RefPic, l: usize, out: &mut [u8], os: usize| match comp {
            0 => mc_luma(pic, bx, by, bw, bh, mvs[l], out, os),
            1 => mc_chroma(&pic.cb, pic_cw, pic_ch, bx, by, bw, bh, mvs[l], out, os),
            _ => mc_chroma(&pic.cr, pic_cw, pic_ch, bx, by, bw, bh, mvs[l], out, os),
        };
        let plane: &mut [u8] = match comp {
            0 => &mut dec.pic.luma,
            1 => &mut dec.pic.cb,
            _ => &mut dec.pic.cr,
        };
        let dst = &mut plane[py * stride + px..];
        if !bi {
            let pic = pic_of(single)?;
            match (wts[comp], whole(pic, single)) {
                // Default prediction from one list: copy the reference
                // samples, or interpolate straight into the picture.
                (None, Some((s, ss))) => put(bw, s, ss, bh, dst, stride),
                (None, None) => interp(pic, single, dst, stride),
                (Some((log_wd, w0, o0, _, _)), Some((s, ss))) => weigh(bw, s, ss, bh, log_wd, w0, o0, dst, stride),
                (Some((log_wd, w0, o0, _, _)), None) => {
                    let mut p = [0u8; 256];
                    interp(pic, single, &mut p, bw);
                    weigh(bw, &p, bw, bh, log_wd, w0, o0, dst, stride);
                }
            }
        } else {
            let (pic0, pic1) = (pic_of(0)?, pic_of(1)?);
            let how = blend_of(wts[comp]);
            match (whole(pic0, 0), whole(pic1, 1)) {
                (Some((a, sa)), Some((b, sb))) => blend(bw, a, sa, b, sb, bh, how, dst, stride),
                (v0, v1) => {
                    let mut p0 = [0u8; 256];
                    let mut p1 = [0u8; 256];
                    let (a, sa) = match v0 {
                        Some(v) => v,
                        None => {
                            interp(pic0, 0, &mut p0, bw);
                            (&p0[..], bw)
                        }
                    };
                    let (b, sb) = match v1 {
                        Some(v) => v,
                        None => {
                            interp(pic1, 1, &mut p1, bw);
                            (&p1[..], bw)
                        }
                    };
                    blend(bw, a, sa, b, sb, bh, how, dst, stride);
                }
            }
        }
    }
    Ok(())
}

/// Inter sample prediction of a whole macroblock from its stored motion.
pub fn predict_mb(dec: &mut Decoder, mb_addr: usize) -> R<()> {
    let (mv, refs) = {
        let m = &dec.pic.mbs[mb_addr];
        (m.mv, m.ref_idx)
    };
    let (mbx, mby) = dec.mb_xy(mb_addr);
    let ox = mbx as usize * 16;
    let oy = mby as usize * 16;

    let same_refs = (0..2).all(|l| refs[l].iter().all(|&r| r == refs[l][0]));
    let same_mvs = (0..2).all(|l| mv[l].iter().all(|&v| v == mv[l][0]));
    if same_refs && same_mvs {
        return predict_block(dec, ox, oy, 16, 16, [refs[0][0], refs[1][0]], [mv[0][0], mv[1][0]]);
    }
    for q in 0..4 {
        let bx0 = (q % 2) * 2;
        let by0 = (q / 2) * 2;
        let first = by0 * 4 + bx0;
        let r = [refs[0][q], refs[1][q]];
        let uniform = (0..2).all(|l| {
            (0..4).all(|s| mv[l][(by0 + s / 2) * 4 + bx0 + s % 2] == mv[l][first])
        });
        if uniform {
            predict_block(dec, ox + bx0 * 4, oy + by0 * 4, 8, 8, r, [mv[0][first], mv[1][first]])?;
        } else {
            for s in 0..4 {
                let bx = bx0 + s % 2;
                let by = by0 + s / 2;
                let b = by * 4 + bx;
                predict_block(dec, ox + bx * 4, oy + by * 4, 4, 4, r, [mv[0][b], mv[1][b]])?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Weights equal to 2^logWD without offsets give the default
    /// prediction, which is why `predict_block` drops them.
    #[test]
    fn default_weights_equal_the_default_prediction() {
        for log_wd in 0..=7u32 {
            let one = 1i32 << log_wd;
            for p0 in 0..=255u8 {
                assert_eq!(weight_uni(p0, log_wd, one, 0), p0);
                for p1 in 0..=255u8 {
                    assert_eq!(weight_bi(p0, p1, (log_wd, one, 0, one, 0)), avg2(p0, p1));
                }
            }
        }
    }

    /// 8.4.2.2.1 written out sample by sample with clamped coordinates:
    /// every intermediate value is computed for every sample. The block
    /// functions above must return exactly these samples.
    fn reference_luma(pic: &RefPic, x0: i32, y0: i32, w: usize, h: usize, mv: [i16; 2]) -> Vec<u8> {
        let xf = mv[0] & 3;
        let yf = mv[1] & 3;
        let xi = x0 + (mv[0] as i32 >> 2);
        let yi = y0 + (mv[1] as i32 >> 2);
        let at = |x: i32, y: i32| -> i32 {
            let xx = clamp_i32(x, 0, pic.luma_w as i32 - 1) as usize;
            let yy = clamp_i32(y, 0, pic.luma_h as i32 - 1) as usize;
            pic.luma[yy * pic.luma_w + xx] as i32
        };
        let tap = |p: [i32; 6]| p[0] - 5 * p[1] + 20 * p[2] + 20 * p[3] - 5 * p[4] + p[5];
        // Raw horizontal sum centred between (x, y) and (x + 1, y).
        let b1 = |x: i32, y: i32| tap([at(x - 2, y), at(x - 1, y), at(x, y), at(x + 1, y), at(x + 2, y), at(x + 3, y)]);
        // Raw vertical sum centred between (x, y) and (x, y + 1).
        let h1 = |x: i32, y: i32| tap([at(x, y - 2), at(x, y - 1), at(x, y), at(x, y + 1), at(x, y + 2), at(x, y + 3)]);
        let mut out = vec![0u8; w * h];
        for j in 0..h {
            for i in 0..w {
                let (x, y) = (xi + i as i32, yi + j as i32);
                let g = at(x, y);
                let hh = at(x + 1, y);
                let m_int = at(x, y + 1);
                let b = clip255((b1(x, y) + 16) >> 5) as i32;
                let s = clip255((b1(x, y + 1) + 16) >> 5) as i32;
                let hv = clip255((h1(x, y) + 16) >> 5) as i32;
                let m = clip255((h1(x + 1, y) + 16) >> 5) as i32;
                let j1 = tap([b1(x, y - 2), b1(x, y - 1), b1(x, y), b1(x, y + 1), b1(x, y + 2), b1(x, y + 3)]);
                let jc = clip255((j1 + 512) >> 10) as i32;
                let v = match (xf, yf) {
                    (0, 0) => g,
                    (0, 1) => (g + hv + 1) >> 1,
                    (0, 2) => hv,
                    (0, 3) => (m_int + hv + 1) >> 1,
                    (1, 0) => (g + b + 1) >> 1,
                    (1, 1) => (b + hv + 1) >> 1,
                    (1, 2) => (hv + jc + 1) >> 1,
                    (1, 3) => (hv + s + 1) >> 1,
                    (2, 0) => b,
                    (2, 1) => (b + jc + 1) >> 1,
                    (2, 2) => jc,
                    (2, 3) => (jc + s + 1) >> 1,
                    (3, 0) => (hh + b + 1) >> 1,
                    (3, 1) => (b + m + 1) >> 1,
                    (3, 2) => (jc + m + 1) >> 1,
                    _ => (m + s + 1) >> 1,
                };
                out[j * w + i] = v as u8;
            }
        }
        out
    }

    /// 8.4.2.2.2 sample by sample with clamped coordinates.
    fn reference_chroma(plane: &[u8], cw: usize, ch: usize, x0: i32, y0: i32, w: usize, h: usize, mv: [i16; 2]) -> Vec<u8> {
        let xf = (mv[0] & 7) as i32;
        let yf = (mv[1] & 7) as i32;
        let xi = x0 + (mv[0] as i32 >> 3);
        let yi = y0 + (mv[1] as i32 >> 3);
        let at = |x: i32, y: i32| -> i32 {
            plane[clamp_i32(y, 0, ch as i32 - 1) as usize * cw + clamp_i32(x, 0, cw as i32 - 1) as usize] as i32
        };
        let mut out = vec![0u8; w * h];
        for j in 0..h {
            for i in 0..w {
                let (x, y) = (xi + i as i32, yi + j as i32);
                let v = ((8 - xf) * (8 - yf) * at(x, y)
                    + xf * (8 - yf) * at(x + 1, y)
                    + (8 - xf) * yf * at(x, y + 1)
                    + xf * yf * at(x + 1, y + 1)
                    + 32)
                    >> 6;
                out[j * w + i] = v as u8;
            }
        }
        out
    }

    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> u32 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) as u32
        }
    }

    /// A picture whose samples exercise the clipping of the 6-tap filter:
    /// noise in one half, saturated black/white stripes in the other.
    fn test_pic(w: usize, h: usize, seed: u64) -> RefPic {
        let mut r = Lcg(seed);
        let mut fill = |pw: usize, ph: usize| -> Vec<u8> {
            let mut p = vec![0u8; pw * ph];
            for y in 0..ph {
                for x in 0..pw {
                    p[y * pw + x] = if y < ph / 2 {
                        r.next() as u8
                    } else if (r.next() & 3) == 0 {
                        255
                    } else {
                        0
                    };
                }
            }
            p
        };
        let luma = fill(w, h);
        let cb = fill(w / 2, h / 2);
        let cr = fill(w / 2, h / 2);
        RefPic { id: 0, poc: 0, luma_w: w, luma_h: h, luma, cb, cr, mbs: Vec::new() }
    }

    #[test]
    fn luma_blocks_match_the_per_sample_definition() {
        let pic = test_pic(48, 32, 7);
        let mut r = Lcg(99);
        for &w in &[4usize, 8, 16] {
            // Every fraction at positions inside, across and far outside the picture.
            for y0 in [-40i32, -19, -3, 0, 2, 9, 14, 30, 45] {
                for x0 in [-40i32, -19, -3, 0, 2, 11, 30, 44, 60] {
                    for frac in 0..16i16 {
                        let mv = [frac & 3, frac >> 2];
                        let want = reference_luma(&pic, x0, y0, w, w, mv);
                        // Destination with a stride wider than the block and a canary around it.
                        let ds = w + 3;
                        let mut dst = vec![0xA5u8; ds * w + 5];
                        mc_luma(&pic, x0, y0, w, w, mv, &mut dst, ds);
                        for j in 0..w {
                            assert_eq!(&dst[j * ds..j * ds + w], &want[j * w..(j + 1) * w], "w {} at ({}, {}) mv {:?} row {}", w, x0, y0, mv, j);
                            if j + 1 < w {
                                assert!(dst[j * ds + w..(j + 1) * ds].iter().all(|&v| v == 0xA5), "wrote outside the block");
                            }
                        }
                    }
                }
            }
            // Random motion vectors, including large ones.
            for _ in 0..2000 {
                let x0 = (r.next() % 48) as i32;
                let y0 = (r.next() % 32) as i32;
                let mv = [(r.next() % 400) as i16 - 200, (r.next() % 400) as i16 - 200];
                let want = reference_luma(&pic, x0, y0, w, w, mv);
                let mut dst = vec![0u8; w * w];
                mc_luma(&pic, x0, y0, w, w, mv, &mut dst, w);
                assert_eq!(dst, want, "w {} at ({}, {}) mv {:?}", w, x0, y0, mv);
            }
        }
    }

    #[test]
    fn chroma_blocks_match_the_per_sample_definition() {
        let pic = test_pic(48, 32, 11);
        let (cw, ch) = (24usize, 16usize);
        let mut r = Lcg(5);
        for &w in &[2usize, 4, 8] {
            for y0 in [-20i32, -9, -1, 0, 3, 8, 14, 15, 30] {
                for x0 in [-20i32, -9, -1, 0, 5, 16, 22, 23, 40] {
                    for frac in 0..64i16 {
                        let mv = [frac & 7, frac >> 3];
                        let want = reference_chroma(&pic.cb, cw, ch, x0, y0, w, w, mv);
                        let ds = w + 2;
                        let mut dst = vec![0x5Au8; ds * w + 3];
                        mc_chroma(&pic.cb, cw, ch, x0, y0, w, w, mv, &mut dst, ds);
                        for j in 0..w {
                            assert_eq!(&dst[j * ds..j * ds + w], &want[j * w..(j + 1) * w], "w {} at ({}, {}) mv {:?} row {}", w, x0, y0, mv, j);
                            if j + 1 < w {
                                assert!(dst[j * ds + w..(j + 1) * ds].iter().all(|&v| v == 0x5A), "wrote outside the block");
                            }
                        }
                    }
                }
            }
            for _ in 0..2000 {
                let x0 = (r.next() % 24) as i32;
                let y0 = (r.next() % 16) as i32;
                let mv = [(r.next() % 600) as i16 - 300, (r.next() % 600) as i16 - 300];
                let want = reference_chroma(&pic.cr, cw, ch, x0, y0, w, w, mv);
                let mut dst = vec![0u8; w * w];
                mc_chroma(&pic.cr, cw, ch, x0, y0, w, w, mv, &mut dst, w);
                assert_eq!(dst, want, "w {} at ({}, {}) mv {:?}", w, x0, y0, mv);
            }
        }
    }

    /// A whole-sample view into the reference plane holds exactly the
    /// samples the interpolation returns, and a view is refused only for
    /// a fractional vector or a block that leaves the picture.
    #[test]
    fn whole_sample_views_equal_the_interpolated_block() {
        let pic = test_pic(48, 32, 21);
        let mut r = Lcg(9);
        let mut seen = [0usize; 3];
        for _ in 0..30000 {
            let comp = r.next() as usize % 3;
            let w = if comp == 0 { [4usize, 8, 16][r.next() as usize % 3] } else { [2usize, 4, 8][r.next() as usize % 3] };
            let h = w;
            let (pw, ph, unit) = if comp == 0 { (48usize, 32usize, 4i16) } else { (24, 16, 8) };
            let x0 = (r.next() as usize % pw) as i32;
            let y0 = (r.next() as usize % ph) as i32;
            let mut mv = [(r.next() as usize % 200) as i16 - 100, (r.next() as usize % 200) as i16 - 100];
            if r.next() as usize % 4 != 0 {
                mv = [mv[0] / unit * unit, mv[1] / unit * unit];
            }
            let mut want = vec![0u8; w * h];
            match comp {
                0 => mc_luma(&pic, x0, y0, w, h, mv, &mut want, w),
                1 => mc_chroma(&pic.cb, pw, ph, x0, y0, w, h, mv, &mut want, w),
                _ => mc_chroma(&pic.cr, pw, ph, x0, y0, w, h, mv, &mut want, w),
            }
            match whole_block(&pic, comp, x0, y0, w, h, mv) {
                Some((src, ss)) => {
                    seen[comp] += 1;
                    for j in 0..h {
                        assert_eq!(&src[j * ss..j * ss + w], &want[j * w..(j + 1) * w], "comp {} at ({}, {}) mv {:?} row {}", comp, x0, y0, mv, j);
                    }
                }
                None => {
                    let fractional = (mv[0] | mv[1]) & (unit - 1) != 0;
                    let xi = x0 + (mv[0] as i32).div_euclid(unit as i32);
                    let yi = y0 + (mv[1] as i32).div_euclid(unit as i32);
                    let inside = xi >= 0 && yi >= 0 && xi + w as i32 <= pw as i32 && yi + h as i32 <= ph as i32;
                    assert!(fractional || !inside, "view refused for comp {} at ({}, {}) mv {:?}", comp, x0, y0, mv);
                }
            }
        }
        assert!(seen.iter().all(|&n| n > 100), "too few whole-sample cases: {:?}", seen);
    }

    /// The row kernels (copy, one-list weighting, two-list combination in
    /// its three forms) give the samples of the per-sample formulas
    /// 8-453 to 8-457 and write nothing outside the block.
    #[test]
    fn row_kernels_match_the_per_sample_formulas() {
        let mut r = Lcg(77);
        let mut sample = |r: &mut Lcg| -> u8 {
            match r.next() as usize % 6 {
                0 => 0,
                1 => 255,
                _ => r.next() as u8,
            }
        };
        let mut forms = [0usize; 3];
        for round in 0..6000usize {
            let w = [2usize, 4, 8, 16][round % 4];
            let h = [2usize, 4, 8, 16][r.next() as usize % 4];
            let sa = w + r.next() as usize % 5;
            let sb = w + r.next() as usize % 5;
            let ds = w + r.next() as usize % 5;
            let a: Vec<u8> = (0..sa * h).map(|_| sample(&mut r)).collect();
            let b: Vec<u8> = (0..sb * h).map(|_| sample(&mut r)).collect();
            let signed = |r: &mut Lcg| (r.next() as usize % 256) as i32 - 128;

            let wt: Option<Wt> = match round % 5 {
                0 => None,
                1 | 2 => {
                    // The implicit weights of 8.4.2.3.1: w0 + w1 = 64, logWD 5.
                    let d = (r.next() as usize % 193) as i32 - 64;
                    Some((5, 64 - d, 0, d, 0))
                }
                _ => Some(((r.next() as usize % 8) as u32, signed(&mut r), signed(&mut r), signed(&mut r), signed(&mut r))),
            };
            let form = blend_of(wt);
            forms[match form {
                Blend::Avg => 0,
                Blend::Bi16(..) => 1,
                Blend::Bi(..) => 2,
            }] += 1;
            let mut dst = vec![0xA5u8; ds * h];
            blend(w, &a, sa, &b, sb, h, form, &mut dst, ds);
            for j in 0..h {
                for i in 0..ds {
                    let got = dst[j * ds + i];
                    if i >= w {
                        assert_eq!(got, 0xA5, "combination wrote outside the block");
                        continue;
                    }
                    let (p, q) = (a[j * sa + i], b[j * sb + i]);
                    let want = match wt {
                        None => ((p as u16 + q as u16 + 1) >> 1) as u8,
                        Some(wt) => weight_bi(p, q, wt),
                    };
                    assert_eq!(got, want, "w {} wt {:?} samples {} {}", w, wt, p, q);
                }
            }

            let mut dst = vec![0xA5u8; ds * h];
            put(w, &a, sa, h, &mut dst, ds);
            let (log_wd, wv, o) = ((r.next() as usize % 8) as u32, signed(&mut r), signed(&mut r));
            let mut wdst = vec![0xA5u8; ds * h];
            weigh(w, &a, sa, h, log_wd, wv, o, &mut wdst, ds);
            for j in 0..h {
                for i in 0..ds {
                    if i >= w {
                        assert_eq!((dst[j * ds + i], wdst[j * ds + i]), (0xA5, 0xA5), "one-list kernel wrote outside the block");
                        continue;
                    }
                    let p = a[j * sa + i];
                    assert_eq!(dst[j * ds + i], p);
                    assert_eq!(wdst[j * ds + i], weight_uni(p, log_wd, wv, o), "w {} logWD {} weight {} offset {} sample {}", w, log_wd, wv, o, p);
                }
            }
        }
        assert!(forms.iter().all(|&n| n > 500), "a combination form was not exercised: {:?}", forms);
    }
}
