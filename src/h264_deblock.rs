//! H.264 in-loop deblocking filter (ITU-T H.264 §8.7).
//! 4:2:0, 8-bit, frame macroblocks, intra and inter pictures.
//!
//! The boundary strength of every 4-sample edge segment is derived from
//! the macroblock kinds, the coded-coefficient flags and the motion data
//! of the two blocks next to it (§8.7.2.1). The slice controls
//! (disable_deblocking_filter_idc and the two offsets) are those of the
//! slice that contains the macroblock being filtered.

use crate::h264::tables::QP_C_MAP;
use crate::h264::{Decoder, MbInfo, MbKind};
use crate::R;

// ---- Tables (§8.7.2.2) ----

const ALPHA_TABLE: [i32; 52] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 4, 4, 5, 6, 7, 8, 9, 10,
    12, 13, 15, 17, 20, 22, 25, 28, 32, 36, 40, 45, 50, 56, 63, 71, 80, 90,
    101, 113, 127, 144, 162, 182, 203, 226, 255, 255,
];

const BETA_TABLE: [i32; 52] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 2, 2, 3, 3, 3, 3, 4,
    4, 4, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13, 14, 14,
    15, 15, 16, 16, 17, 17, 18, 18,
];

const TC0_TABLE: [[i32; 52]; 3] = [
    // bS = 1
    [
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 4, 4, 4, 5, 6, 6,
        7, 8, 9, 10, 11, 13,
    ],
    // bS = 2
    [
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1,
        1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 4, 4, 5, 5, 6, 7, 8, 8,
        10, 11, 12, 13, 15, 17,
    ],
    // bS = 3
    [
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1,
        1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 4, 4, 4, 5, 6, 6, 7, 8, 9, 10, 11,
        13, 14, 16, 18, 20, 23, 25,
    ],
];

#[inline]
fn clip3(lo: i32, hi: i32, v: i32) -> i32 {
    v.max(lo).min(hi)
}

#[inline]
fn clip_u8(v: i32) -> i32 {
    v.max(0).min(255)
}

#[inline]
fn thresholds(qp_p: i32, qp_q: i32, alpha_off: i32, beta_off: i32) -> (i32, i32, i32) {
    let qpav = (qp_p + qp_q + 1) >> 1;
    let ia = clip3(0, 51, qpav + alpha_off);
    let ib = clip3(0, 51, qpav + beta_off);
    (ia, ALPHA_TABLE[ia as usize], BETA_TABLE[ib as usize])
}

/// Filter one line perpendicular to a luma edge (§8.7.2.3, §8.7.2.4).
/// `win` starts at sample p3 and holds the 8 samples p3..q3 `step` apart.
#[inline(always)]
fn filter_luma(win: &mut [u8], step: usize, bs: u8, alpha: i32, beta: i32, tc0: i32) {
    let p0 = win[3 * step] as i32;
    let q0 = win[4 * step] as i32;
    let p1 = win[2 * step] as i32;
    let q1 = win[5 * step] as i32;

    if (p0 - q0).abs() >= alpha || (p1 - p0).abs() >= beta || (q1 - q0).abs() >= beta {
        return;
    }
    let p2 = win[step] as i32;
    let q2 = win[6 * step] as i32;
    let ap = (p2 - p0).abs() < beta;
    let aq = (q2 - q0).abs() < beta;

    if bs < 4 {
        let tc = tc0 + ap as i32 + aq as i32;
        let delta = clip3(-tc, tc, ((q0 - p0) * 4 + (p1 - q1) + 4) >> 3);
        win[3 * step] = clip_u8(p0 + delta) as u8;
        win[4 * step] = clip_u8(q0 - delta) as u8;
        let avg = (p0 + q0 + 1) >> 1;
        if ap {
            let np1 = p1 + clip3(-tc0, tc0, (p2 + avg - 2 * p1) >> 1);
            win[2 * step] = clip_u8(np1) as u8;
        }
        if aq {
            let nq1 = q1 + clip3(-tc0, tc0, (q2 + avg - 2 * q1) >> 1);
            win[5 * step] = clip_u8(nq1) as u8;
        }
    } else {
        let small_ap = (p0 - q0).abs() < (alpha >> 2) + 2;
        if small_ap && ap {
            let p3 = win[0] as i32;
            let np0 = (p2 + 2 * p1 + 2 * p0 + 2 * q0 + q1 + 4) >> 3;
            let np1 = (p2 + p1 + p0 + q0 + 2) >> 2;
            let np2 = (2 * p3 + 3 * p2 + p1 + p0 + q0 + 4) >> 3;
            win[3 * step] = clip_u8(np0) as u8;
            win[2 * step] = clip_u8(np1) as u8;
            win[step] = clip_u8(np2) as u8;
        } else {
            let np0 = (2 * p1 + p0 + q1 + 2) >> 2;
            win[3 * step] = clip_u8(np0) as u8;
        }
        if small_ap && aq {
            let q3 = win[7 * step] as i32;
            let nq0 = (q2 + 2 * q1 + 2 * q0 + 2 * p0 + p1 + 4) >> 3;
            let nq1 = (q2 + q1 + q0 + p0 + 2) >> 2;
            let nq2 = (2 * q3 + 3 * q2 + q1 + q0 + p0 + 4) >> 3;
            win[4 * step] = clip_u8(nq0) as u8;
            win[5 * step] = clip_u8(nq1) as u8;
            win[6 * step] = clip_u8(nq2) as u8;
        } else {
            let nq0 = (2 * q1 + q0 + p1 + 2) >> 2;
            win[4 * step] = clip_u8(nq0) as u8;
        }
    }
}

/// Filter one line perpendicular to a chroma edge. `win` starts at
/// sample p1 and holds the 4 samples p1..q1 `step` apart.
#[inline(always)]
fn filter_chroma(win: &mut [u8], step: usize, bs: u8, alpha: i32, beta: i32, tc0: i32) {
    let p1 = win[0] as i32;
    let p0 = win[step] as i32;
    let q0 = win[2 * step] as i32;
    let q1 = win[3 * step] as i32;

    if (p0 - q0).abs() >= alpha || (p1 - p0).abs() >= beta || (q1 - q0).abs() >= beta {
        return;
    }

    if bs == 4 {
        let np0 = (2 * p1 + p0 + q1 + 2) >> 2;
        let nq0 = (2 * q1 + q0 + p1 + 2) >> 2;
        win[step] = clip_u8(np0) as u8;
        win[2 * step] = clip_u8(nq0) as u8;
    } else {
        let tc = tc0 + 1;
        let delta = clip3(-tc, tc, ((q0 - p0) * 4 + (p1 - q1) + 4) >> 3);
        win[step] = clip_u8(p0 + delta) as u8;
        win[2 * step] = clip_u8(q0 - delta) as u8;
    }
}

/// What the filter needs to know about one macroblock.
#[derive(Clone, Copy)]
struct MbParam {
    present: bool,
    inter: bool,
    t8x8: bool,
    /// Inter macroblock whose 16 blocks all share one motion (both
    /// lists): no inner edge can pass the motion test of §8.7.2.1.
    uniform: bool,
    slice: u32,
    /// QP_Y as used by the filter: 0 for I_PCM (§8.7.2.2).
    qp: i32,
    qpc: i32,
    qcr: i32,
    /// Bit `by * 4 + bx`: the 4x4 luma block, or the 8x8 block that
    /// contains it when the macroblock uses the 8x8 transform, has
    /// non-zero transform coefficients.
    nz: u16,
}

/// True when the 4x4 luma block (bx, by) of `m`, or the 8x8 block that
/// contains it when the macroblock uses the 8x8 transform, has non-zero
/// transform coefficients.
#[inline]
fn coded(m: &MbInfo, bx: usize, by: usize) -> bool {
    if m.use_8x8 {
        m.coded_luma8[(by / 2) * 2 + bx / 2]
    } else {
        m.coded_luma[by * 4 + bx]
    }
}

#[inline]
fn mv_far(a: [i16; 2], b: [i16; 2]) -> bool {
    (a[0] as i32 - b[0] as i32).abs() >= 4 || (a[1] as i32 - b[1] as i32).abs() >= 4
}

/// The motion test of §8.7.2.1 for two inter-predicted 4x4 blocks: true
/// when they use different reference pictures or a different number of
/// motion vectors, or when the motion vectors that refer to the same
/// picture differ by 4 or more quarter samples in a component. Which list
/// a reference picture is addressed through does not matter.
fn motion_differs(p: &MbInfo, pb: (usize, usize), q: &MbInfo, qb: (usize, usize)) -> bool {
    let pq = (pb.1 / 2) * 2 + pb.0 / 2;
    let qq = (qb.1 / 2) * 2 + qb.0 / 2;
    let pi = pb.1 * 4 + pb.0;
    let qi = qb.1 * 4 + qb.0;
    let pr = [p.ref_id[0][pq], p.ref_id[1][pq]];
    let qr = [q.ref_id[0][qq], q.ref_id[1][qq]];
    let pm = [p.mv[0][pi], p.mv[1][pi]];
    let qm = [q.mv[0][qi], q.mv[1][qi]];
    let pn = (pr[0] >= 0) as u32 + (pr[1] >= 0) as u32;
    let qn = (qr[0] >= 0) as u32 + (qr[1] >= 0) as u32;
    if pn != qn {
        return true;
    }
    if pn == 1 {
        let (pl, ql) = ((pr[0] < 0) as usize, (qr[0] < 0) as usize);
        return pr[pl] != qr[ql] || mv_far(pm[pl], qm[ql]);
    }
    // Two motion vectors on both sides.
    let same_order = pr[0] == qr[0] && pr[1] == qr[1];
    let cross_order = pr[0] == qr[1] && pr[1] == qr[0];
    if !same_order && !cross_order {
        return true;
    }
    if pr[0] != pr[1] {
        if same_order {
            mv_far(pm[0], qm[0]) || mv_far(pm[1], qm[1])
        } else {
            mv_far(pm[0], qm[1]) || mv_far(pm[1], qm[0])
        }
    } else {
        // Both vectors of both blocks refer to the same picture.
        (mv_far(pm[0], qm[0]) || mv_far(pm[1], qm[1]))
            && (mv_far(pm[0], qm[1]) || mv_far(pm[1], qm[0]))
    }
}

#[inline]
fn tc0_of(bs: u8, ia: i32) -> i32 {
    if bs < 4 {
        TC0_TABLE[(bs - 1) as usize][ia as usize]
    } else {
        0
    }
}

/// Filter one luma edge of a macroblock: 4 segments of 4 lines.
/// `idx0` is the index of the first q0 sample, `along` the index step
/// along the edge and `across` the step from the p side to the q side.
#[inline(always)]
fn luma_edge(plane: &mut [u8], idx0: usize, along: usize, across: usize, bs: [u8; 4], th: (i32, i32, i32)) {
    let (ia, alpha, beta) = th;
    if alpha == 0 || beta == 0 {
        // No sample difference is below a zero threshold.
        return;
    }
    for (s, &b) in bs.iter().enumerate() {
        if b == 0 {
            continue;
        }
        let tc0 = tc0_of(b, ia);
        for l in 0..4 {
            let q0 = idx0 + (s * 4 + l) * along;
            let start = q0 - 4 * across;
            filter_luma(&mut plane[start..start + 7 * across + 1], across, b, alpha, beta, tc0);
        }
    }
}

/// Filter one chroma edge of a macroblock: 4 segments of 2 lines, with
/// the strengths of the luma edge it corresponds to.
#[inline(always)]
fn chroma_edge(plane: &mut [u8], idx0: usize, along: usize, across: usize, bs: [u8; 4], th: (i32, i32, i32)) {
    let (ia, alpha, beta) = th;
    if alpha == 0 || beta == 0 {
        return;
    }
    for (s, &b) in bs.iter().enumerate() {
        if b == 0 {
            continue;
        }
        let tc0 = tc0_of(b, ia);
        for l in 0..2 {
            let q0 = idx0 + (s * 2 + l) * along;
            let start = q0 - 2 * across;
            filter_chroma(&mut plane[start..start + 3 * across + 1], across, b, alpha, beta, tc0);
        }
    }
}

/// Boundary strengths (§8.7.2.1) of the 4 segments of the edge between
/// macroblock `p` and macroblock `q` (the left or upper neighbour and
/// the current macroblock). `pb(s)` and `qb(s)` give the two blocks next
/// to segment `s`.
#[inline(always)]
fn mb_edge_strength(
    p: &MbInfo,
    pp: &MbParam,
    q: &MbInfo,
    qp: &MbParam,
    pb: impl Fn(usize) -> (usize, usize),
    qb: impl Fn(usize) -> (usize, usize),
) -> [u8; 4] {
    if !pp.inter || !qp.inter {
        return [4; 4];
    }
    let mut out = [0u8; 4];
    // With one motion per macroblock on both sides the motion test has
    // the same answer for all 4 segments.
    let shared = if pp.uniform && qp.uniform {
        Some(motion_differs(p, pb(0), q, qb(0)) as u8)
    } else {
        None
    };
    for (s, o) in out.iter_mut().enumerate() {
        let (a, b) = (pb(s), qb(s));
        *o = if (pp.nz >> (a.1 * 4 + a.0)) & 1 != 0 || (qp.nz >> (b.1 * 4 + b.0)) & 1 != 0 {
            2
        } else {
            match shared {
                Some(v) => v,
                None => motion_differs(p, a, q, b) as u8,
            }
        };
    }
    out
}

/// Boundary strengths of the 4 segments of an edge inside macroblock
/// `q`, between the blocks `pb(s)` and `qb(s)`.
#[inline(always)]
fn inner_edge_strength(
    q: &MbInfo,
    qp: &MbParam,
    pb: impl Fn(usize) -> (usize, usize),
    qb: impl Fn(usize) -> (usize, usize),
) -> [u8; 4] {
    if !qp.inter {
        return [3; 4];
    }
    let mut out = [0u8; 4];
    for (s, o) in out.iter_mut().enumerate() {
        let (a, b) = (pb(s), qb(s));
        *o = if (qp.nz >> (a.1 * 4 + a.0)) & 1 != 0 || (qp.nz >> (b.1 * 4 + b.0)) & 1 != 0 {
            2
        } else if qp.uniform {
            0
        } else {
            motion_differs(q, a, q, b) as u8
        };
    }
    out
}

pub fn deblock_picture(dec: &mut Decoder) -> R<()> {
    let wmb = dec.pic.width_mbs as usize;
    let hmb = dec.pic.height_mbs as usize;
    let luma_w = dec.pic.luma_w as usize;
    let chroma_w = luma_w / 2;
    let off_cb = dec.pps.chroma_qp_index_offset;
    let off_cr = dec.pps.second_chroma_qp_index_offset;

    let infos: Vec<MbParam> = dec
        .pic
        .mbs
        .iter()
        .map(|m| {
            let qp = if m.kind == MbKind::IPcm { 0 } else { m.qp as i32 };
            let inter = m.kind == MbKind::Inter;
            let mut nz = 0u16;
            for by in 0..4 {
                for bx in 0..4 {
                    nz |= (coded(m, bx, by) as u16) << (by * 4 + bx);
                }
            }
            let uniform = inter
                && m.mv[0] == [m.mv[0][0]; 16]
                && m.mv[1] == [m.mv[1][0]; 16]
                && m.ref_id[0] == [m.ref_id[0][0]; 4]
                && m.ref_id[1] == [m.ref_id[1][0]; 4];
            MbParam {
                present: m.present,
                inter,
                t8x8: m.use_8x8,
                uniform,
                slice: m.slice_id as u32,
                qp,
                qpc: QP_C_MAP[clip3(0, 51, qp + off_cb) as usize],
                qcr: QP_C_MAP[clip3(0, 51, qp + off_cr) as usize],
                nz,
            }
        })
        .collect();

    for mby in 0..hmb {
        for mbx in 0..wmb {
            let cur_i = mby * wmb + mbx;
            let cur = infos[cur_i];
            if !cur.present {
                continue;
            }
            let sd = match dec.slice_deblock.get(cur.slice as usize) {
                Some(sd) => *sd,
                None => return Err(crate::io_err("backend_failure", "deblocking: slice parameters missing")),
            };
            if sd.idc == 1 {
                continue;
            }
            let alpha_off = sd.alpha_c0_offset;
            let beta_off = sd.beta_offset;

            let left_i = if mbx > 0 { Some(cur_i - 1) } else { None };
            let top_i = if mby > 0 { Some(cur_i - wmb) } else { None };
            let usable = |i: Option<usize>| -> Option<usize> {
                let i = i?;
                let n = infos[i];
                if n.present && !(sd.idc == 2 && n.slice != cur.slice) {
                    Some(i)
                } else {
                    None
                }
            };
            let left_i = usable(left_i);
            let top_i = usable(top_i);

            // Boundary strengths: [edge][segment], vertical then horizontal.
            let mut bs_v = [[0u8; 4]; 4];
            let mut bs_h = [[0u8; 4]; 4];
            {
                let mbs = &dec.pic.mbs;
                let q = &mbs[cur_i];
                if let Some(li) = left_i {
                    bs_v[0] = mb_edge_strength(&mbs[li], &infos[li], q, &cur, |s| (3, s), |s| (0, s));
                }
                if let Some(ti) = top_i {
                    bs_h[0] = mb_edge_strength(&mbs[ti], &infos[ti], q, &cur, |s| (s, 3), |s| (s, 0));
                }
                // An inter macroblock without coefficients and with one
                // motion has no inner edge to filter.
                if !(cur.inter && cur.nz == 0 && cur.uniform) {
                    for k in 1..4usize {
                        if cur.t8x8 && k % 2 == 1 {
                            // Edges inside an 8x8 transform block are not
                            // filtered (§8.7).
                            continue;
                        }
                        bs_v[k] = inner_edge_strength(q, &cur, |s| (k - 1, s), |s| (k, s));
                        bs_h[k] = inner_edge_strength(q, &cur, |s| (s, k - 1), |s| (s, k));
                    }
                }
            }

            let x0 = mbx * 16;
            let y0 = mby * 16;
            let cx0 = mbx * 8;
            let cy0 = mby * 8;
            let inner = thresholds(cur.qp, cur.qp, alpha_off, beta_off);
            let inner_cb = thresholds(cur.qpc, cur.qpc, alpha_off, beta_off);
            let inner_cr = thresholds(cur.qcr, cur.qcr, alpha_off, beta_off);

            // ---- Vertical luma edges, left to right ----
            for k in 0..4usize {
                if bs_v[k] == [0; 4] {
                    continue;
                }
                let th = match (k, left_i) {
                    (0, Some(li)) => thresholds(infos[li].qp, cur.qp, alpha_off, beta_off),
                    (0, None) => continue,
                    _ => inner,
                };
                luma_edge(&mut dec.pic.luma, y0 * luma_w + x0 + k * 4, luma_w, 1, bs_v[k], th);
            }

            // ---- Horizontal luma edges, top to bottom ----
            for k in 0..4usize {
                if bs_h[k] == [0; 4] {
                    continue;
                }
                let th = match (k, top_i) {
                    (0, Some(ti)) => thresholds(infos[ti].qp, cur.qp, alpha_off, beta_off),
                    (0, None) => continue,
                    _ => inner,
                };
                luma_edge(&mut dec.pic.luma, (y0 + k * 4) * luma_w + x0, 1, luma_w, bs_h[k], th);
            }

            // ---- Chroma edges: the macroblock edge and the one inner
            // edge, which takes the strengths of luma edge 2 ----
            for (ce, k) in [(0usize, 0usize), (1, 2)] {
                if bs_v[k] == [0; 4] {
                    continue;
                }
                let (th_cb, th_cr) = match (k, left_i) {
                    (0, Some(li)) => (
                        thresholds(infos[li].qpc, cur.qpc, alpha_off, beta_off),
                        thresholds(infos[li].qcr, cur.qcr, alpha_off, beta_off),
                    ),
                    (0, None) => continue,
                    _ => (inner_cb, inner_cr),
                };
                let idx = cy0 * chroma_w + cx0 + ce * 4;
                chroma_edge(&mut dec.pic.cb, idx, chroma_w, 1, bs_v[k], th_cb);
                chroma_edge(&mut dec.pic.cr, idx, chroma_w, 1, bs_v[k], th_cr);
            }
            for (ce, k) in [(0usize, 0usize), (1, 2)] {
                if bs_h[k] == [0; 4] {
                    continue;
                }
                let (th_cb, th_cr) = match (k, top_i) {
                    (0, Some(ti)) => (
                        thresholds(infos[ti].qpc, cur.qpc, alpha_off, beta_off),
                        thresholds(infos[ti].qcr, cur.qcr, alpha_off, beta_off),
                    ),
                    (0, None) => continue,
                    _ => (inner_cb, inner_cr),
                };
                let idx = (cy0 + ce * 4) * chroma_w + cx0;
                chroma_edge(&mut dec.pic.cb, idx, 1, chroma_w, bs_h[k], th_cb);
                chroma_edge(&mut dec.pic.cr, idx, 1, chroma_w, bs_h[k], th_cr);
            }
        }
    }

    Ok(())
}
