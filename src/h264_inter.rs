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
        .motion
        .get(mb_addr)
        .ok_or_else(|| bad("co-located picture has no such macroblock"))?;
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
            for s in 0..4 {
                let blk = ((q / 2) * 2 + s / 2) * 4 + (q % 2) * 2 + s % 2;
                let cblk = if infer8 { corner_block(q) } else { blk };
                let col_zero = l1_short && !col.intra && {
                    let cl = if col.ref_idx[0][q] >= 0 { 0 } else { 1 };
                    let mv = col.mv[cl][cblk];
                    col.ref_idx[cl][q] == 0 && (-1..=1).contains(&mv[0]) && (-1..=1).contains(&mv[1])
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
        let (cl, ref0) = if col.intra {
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
            let mv_col = if col.intra { [0, 0] } else { col.mv[cl][cblk] };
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

    let mut ref_id = [[-1i32; 4]; 2];
    for l in 0..2 {
        for q in 0..4 {
            if ref_idx[l][q] >= 0 {
                ref_id[l][q] = ref_slot(dec, l, ref_idx[l][q])?.pic.id;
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

/// Luma sample interpolation (8.4.2.2.1) of a w x h block whose top-left
/// sample is at (x0, y0); `out` is w * h, row by row.
fn mc_luma(pic: &RefPic, x0: i32, y0: i32, w: usize, h: usize, mv: [i16; 2], out: &mut [u8]) {
    let xf = (mv[0] & 3) as usize;
    let yf = (mv[1] & 3) as usize;
    let xi = x0 + (mv[0] as i32 >> 2);
    let yi = y0 + (mv[1] as i32 >> 2);
    let pw = pic.luma_w as i32;
    let ph = pic.luma_h as i32;

    if xf == 0 && yf == 0 {
        for j in 0..h {
            let yy = clamp_i32(yi + j as i32, 0, ph - 1) as usize;
            for i in 0..w {
                let xx = clamp_i32(xi + i as i32, 0, pw - 1) as usize;
                out[j * w + i] = pic.luma[yy * pic.luma_w + xx];
            }
        }
        return;
    }

    // Window of (w + 5) x (h + 5) integer samples starting at (xi - 2, yi - 2).
    let ww = w + 5;
    let wh = h + 5;
    let mut t = [0i32; WIN * WIN];
    let mut xs = [0usize; WIN];
    for (c, x) in xs.iter_mut().enumerate().take(ww) {
        *x = clamp_i32(xi - 2 + c as i32, 0, pw - 1) as usize;
    }
    for r in 0..wh {
        let yy = clamp_i32(yi - 2 + r as i32, 0, ph - 1) as usize;
        let row = &pic.luma[yy * pic.luma_w..(yy + 1) * pic.luma_w];
        for c in 0..ww {
            t[r * WIN + c] = row[xs[c]] as i32;
        }
    }

    // b1[r][i]: horizontal 6-tap sum at window row r, output column i.
    let mut b1 = [0i32; WIN * 16];
    for r in 0..wh {
        for i in 0..w {
            let p = &t[r * WIN + i..r * WIN + i + 6];
            b1[r * 16 + i] = p[0] - 5 * p[1] + 20 * p[2] + 20 * p[3] - 5 * p[4] + p[5];
        }
    }
    // h1[j][i]: vertical 6-tap sum at output row j, window column i + 2
    // (i runs to w inclusive: column w is the sample to the right).
    let mut h1 = [0i32; 16 * 17];
    for j in 0..h {
        for i in 0..=w {
            let c = i + 2;
            h1[j * 17 + i] = t[j * WIN + c] - 5 * t[(j + 1) * WIN + c] + 20 * t[(j + 2) * WIN + c]
                + 20 * t[(j + 3) * WIN + c]
                - 5 * t[(j + 4) * WIN + c]
                + t[(j + 5) * WIN + c];
        }
    }

    for j in 0..h {
        for i in 0..w {
            let g = t[(j + 2) * WIN + i + 2];
            let hh = t[(j + 2) * WIN + i + 3];
            let m_int = t[(j + 3) * WIN + i + 2];
            let b = clip255((b1[(j + 2) * 16 + i] + 16) >> 5) as i32;
            let s = clip255((b1[(j + 3) * 16 + i] + 16) >> 5) as i32;
            let hv = clip255((h1[j * 17 + i] + 16) >> 5) as i32;
            let m = clip255((h1[j * 17 + i + 1] + 16) >> 5) as i32;
            let jc = || -> i32 {
                let j1 = b1[j * 16 + i] - 5 * b1[(j + 1) * 16 + i] + 20 * b1[(j + 2) * 16 + i]
                    + 20 * b1[(j + 3) * 16 + i]
                    - 5 * b1[(j + 4) * 16 + i]
                    + b1[(j + 5) * 16 + i];
                clip255((j1 + 512) >> 10) as i32
            };
            let v = match (xf, yf) {
                (0, 1) => (g + hv + 1) >> 1,
                (0, 2) => hv,
                (0, 3) => (m_int + hv + 1) >> 1,
                (1, 0) => (g + b + 1) >> 1,
                (1, 1) => (b + hv + 1) >> 1,
                (1, 2) => (hv + jc() + 1) >> 1,
                (1, 3) => (hv + s + 1) >> 1,
                (2, 0) => b,
                (2, 1) => (b + jc() + 1) >> 1,
                (2, 2) => jc(),
                (2, 3) => (jc() + s + 1) >> 1,
                (3, 0) => (hh + b + 1) >> 1,
                (3, 1) => (b + m + 1) >> 1,
                (3, 2) => (jc() + m + 1) >> 1,
                _ => (m + s + 1) >> 1,
            };
            out[j * w + i] = v as u8;
        }
    }
}

/// Chroma sample interpolation (8.4.2.2.2) for 4:2:0.
fn mc_chroma(
    plane: &[u8],
    cw: usize,
    ch: usize,
    x0: i32,
    y0: i32,
    w: usize,
    h: usize,
    mv: [i16; 2],
    out: &mut [u8],
) {
    let xf = (mv[0] & 7) as i32;
    let yf = (mv[1] & 7) as i32;
    let xi = x0 + (mv[0] as i32 >> 3);
    let yi = y0 + (mv[1] as i32 >> 3);
    let (mx, my) = (cw as i32 - 1, ch as i32 - 1);
    for j in 0..h {
        let ya = clamp_i32(yi + j as i32, 0, my) as usize;
        let yb = clamp_i32(yi + j as i32 + 1, 0, my) as usize;
        for i in 0..w {
            let xa = clamp_i32(xi + i as i32, 0, mx) as usize;
            let xb = clamp_i32(xi + i as i32 + 1, 0, mx) as usize;
            let a = plane[ya * cw + xa] as i32;
            let b = plane[ya * cw + xb] as i32;
            let c = plane[yb * cw + xa] as i32;
            let d = plane[yb * cw + xb] as i32;
            let v = ((8 - xf) * (8 - yf) * a + xf * (8 - yf) * b + (8 - xf) * yf * c + xf * yf * d + 32) >> 6;
            out[j * w + i] = v as u8;
        }
    }
}

/// Weights of one colour component: (logWD, w0, o0, w1, o1).
type Wt = (u32, i32, i32, i32, i32);

fn weight_uni(p: u8, log_wd: u32, w: i32, o: i32) -> u8 {
    let p = p as i32;
    if log_wd >= 1 {
        clip255(((p * w + (1 << (log_wd - 1))) >> log_wd) + o)
    } else {
        clip255(p * w + o)
    }
}

fn weight_bi(p0: u8, p1: u8, wt: Wt) -> u8 {
    let (log_wd, w0, o0, w1, o1) = wt;
    clip255(((p0 as i32 * w0 + p1 as i32 * w1 + (1 << log_wd)) >> (log_wd + 1)) + ((o0 + o1 + 1) >> 1))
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
    let (cw, ch) = (w / 2, h / 2);
    let pic_cw = dec.pic.luma_w / 2;
    let pic_ch = dec.pic.luma_h / 2;
    let mut luma = [[0u8; 256]; 2];
    let mut cb = [[0u8; 64]; 2];
    let mut cr = [[0u8; 64]; 2];
    let mut slots: [Option<RefSlot>; 2] = [None, None];
    for l in 0..2 {
        if refs[l] < 0 {
            continue;
        }
        let slot = ref_slot(dec, l, refs[l])?.clone();
        mc_luma(&slot.pic, x0 as i32, y0 as i32, w, h, mvs[l], &mut luma[l]);
        mc_chroma(&slot.pic.cb, pic_cw, pic_ch, (x0 / 2) as i32, (y0 / 2) as i32, cw, ch, mvs[l], &mut cb[l]);
        mc_chroma(&slot.pic.cr, pic_cw, pic_ch, (x0 / 2) as i32, (y0 / 2) as i32, cw, ch, mvs[l], &mut cr[l]);
        slots[l] = Some(slot);
    }

    let bi = refs[0] >= 0 && refs[1] >= 0;
    if !bi && refs[0] < 0 && refs[1] < 0 {
        return Err(io_err("backend_failure", "inter block without a reference"));
    }
    let single = if refs[0] >= 0 { 0 } else { 1 };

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
            let (s0, s1) = match (&slots[0], &slots[1]) {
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

    let lw = dec.pic.luma_w;
    for comp in 0..3 {
        let (bw, bh, px, py, stride) = if comp == 0 {
            (w, h, x0, y0, lw)
        } else {
            (cw, ch, x0 / 2, y0 / 2, pic_cw)
        };
        for j in 0..bh {
            for i in 0..bw {
                let k = j * bw + i;
                let (p0, p1) = match comp {
                    0 => (luma[0][k], luma[1][k]),
                    1 => (cb[0][k], cb[1][k]),
                    _ => (cr[0][k], cr[1][k]),
                };
                let v = if bi {
                    match wts[comp] {
                        Some(wt) => weight_bi(p0, p1, wt),
                        None => ((p0 as u32 + p1 as u32 + 1) >> 1) as u8,
                    }
                } else {
                    let p = if single == 0 { p0 } else { p1 };
                    match wts[comp] {
                        Some((log_wd, w0, o0, _, _)) => weight_uni(p, log_wd, w0, o0),
                        None => p,
                    }
                };
                let idx = (py + j) * stride + px + i;
                match comp {
                    0 => dec.pic.luma[idx] = v,
                    1 => dec.pic.cb[idx] = v,
                    _ => dec.pic.cr[idx] = v,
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
