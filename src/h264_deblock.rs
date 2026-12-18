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

/// Filter one line perpendicular to a luma edge.
/// idx_q0: index of q0 sample. step: index delta from p-side to q-side (one sample).
fn filter4(plane: &mut [u8], idx_q0: isize, step: isize, bs: i32, alpha: i32, beta: i32, tc0: i32) {
    let g = |p: &[u8], i: isize| p[i as usize] as i32;
    let p0 = g(plane, idx_q0 - step);
    let p1 = g(plane, idx_q0 - 2 * step);
    let p2 = g(plane, idx_q0 - 3 * step);
    let p3 = g(plane, idx_q0 - 4 * step);
    let q0 = g(plane, idx_q0);
    let q1 = g(plane, idx_q0 + step);
    let q2 = g(plane, idx_q0 + 2 * step);
    let q3 = g(plane, idx_q0 + 3 * step);

    if (p0 - q0).abs() >= alpha || (p1 - p0).abs() >= beta || (q1 - q0).abs() >= beta {
        return;
    }

    if bs < 4 {
        let mut tc = tc0;
        if (p2 - p0).abs() < beta {
            tc += 1;
        }
        if (q2 - q0).abs() < beta {
            tc += 1;
        }
        let delta = clip3(-tc, tc, ((q0 - p0) * 4 + (p1 - q1) + 4) >> 3);
        let np0 = clip_u8(p0 + delta);
        let nq0 = clip_u8(q0 - delta);
        plane[(idx_q0 - step) as usize] = np0 as u8;
        plane[idx_q0 as usize] = nq0 as u8;
        if (p2 - p0).abs() < beta {
            let avg = (p0 + q0 + 1) >> 1;
            let np1 = p1 + clip3(-tc0, tc0, (p2 + avg - 2 * p1) >> 1);
            plane[(idx_q0 - 2 * step) as usize] = clip_u8(np1) as u8;
        }
        if (q2 - q0).abs() < beta {
            let avg = (p0 + q0 + 1) >> 1;
            let nq1 = q1 + clip3(-tc0, tc0, (q2 + avg - 2 * q1) >> 1);
            plane[(idx_q0 + step) as usize] = clip_u8(nq1) as u8;
        }
    } else {
        let small_ap = (p0 - q0).abs() < (alpha >> 2) + 2;
        if small_ap && (p2 - p0).abs() < beta {
            let np0 = (p2 + 2 * p1 + 2 * p0 + 2 * q0 + q1 + 4) >> 3;
            let np1 = (p2 + p1 + p0 + q0 + 2) >> 2;
            let np2 = (2 * p3 + 3 * p2 + p1 + p0 + q0 + 4) >> 3;
            plane[(idx_q0 - step) as usize] = clip_u8(np0) as u8;
            plane[(idx_q0 - 2 * step) as usize] = clip_u8(np1) as u8;
            plane[(idx_q0 - 3 * step) as usize] = clip_u8(np2) as u8;
        } else {
            let np0 = (2 * p1 + p0 + q1 + 2) >> 2;
            plane[(idx_q0 - step) as usize] = clip_u8(np0) as u8;
        }
        if small_ap && (q2 - q0).abs() < beta {
            let nq0 = (q2 + 2 * q1 + 2 * q0 + 2 * p0 + p1 + 4) >> 3;
            let nq1 = (q2 + q1 + q0 + p0 + 2) >> 2;
            let nq2 = (2 * q3 + 3 * q2 + q1 + q0 + p0 + 4) >> 3;
            plane[idx_q0 as usize] = clip_u8(nq0) as u8;
            plane[(idx_q0 + step) as usize] = clip_u8(nq1) as u8;
            plane[(idx_q0 + 2 * step) as usize] = clip_u8(nq2) as u8;
        } else {
            let nq0 = (2 * q1 + q0 + p1 + 2) >> 2;
            plane[idx_q0 as usize] = clip_u8(nq0) as u8;
        }
    }
}

fn filter_chroma4(plane: &mut [u8], idx_q0: isize, step: isize, bs: i32, alpha: i32, beta: i32, tc0: i32) {
    let g = |p: &[u8], i: isize| p[i as usize] as i32;
    let p0 = g(plane, idx_q0 - step);
    let p1 = g(plane, idx_q0 - 2 * step);
    let q0 = g(plane, idx_q0);
    let q1 = g(plane, idx_q0 + step);

    if (p0 - q0).abs() >= alpha || (p1 - p0).abs() >= beta || (q1 - q0).abs() >= beta {
        return;
    }

    if bs == 4 {
        let np0 = (2 * p1 + p0 + q1 + 2) >> 2;
        let nq0 = (2 * q1 + q0 + p1 + 2) >> 2;
        plane[(idx_q0 - step) as usize] = clip_u8(np0) as u8;
        plane[idx_q0 as usize] = clip_u8(nq0) as u8;
    } else {
        let tc = tc0 + 1;
        let delta = clip3(-tc, tc, ((q0 - p0) * 4 + (p1 - q1) + 4) >> 3);
        let np0 = clip_u8(p0 + delta);
        let nq0 = clip_u8(q0 - delta);
        plane[(idx_q0 - step) as usize] = np0 as u8;
        plane[idx_q0 as usize] = nq0 as u8;
    }
}

#[derive(Clone, Copy)]
struct MbParam {
    present: bool,
    slice: u32,
    /// QP_Y as used by the filter: 0 for I_PCM (§8.7.2.2).
    qp: i32,
    qpc: i32,
    qcr: i32,
    t8x8: bool,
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

/// Boundary strength (§8.7.2.1) of the edge segment between block `pb`
/// of macroblock `p` and block `qb` of macroblock `q`.
fn boundary_strength(p: &MbInfo, pb: (usize, usize), q: &MbInfo, qb: (usize, usize), mb_edge: bool) -> i32 {
    if p.kind != MbKind::Inter || q.kind != MbKind::Inter {
        return if mb_edge { 4 } else { 3 };
    }
    if coded(p, pb.0, pb.1) || coded(q, qb.0, qb.1) {
        return 2;
    }
    if motion_differs(p, pb, q, qb) {
        1
    } else {
        0
    }
}

/// Filter the 4 luma lines of one edge segment.
fn luma_segment(plane: &mut [u8], idx0: i32, step: i32, perp: i32, bs: i32, th: (i32, i32, i32)) {
    if bs == 0 {
        return;
    }
    let (ia, alpha, beta) = th;
    let tc0 = if bs < 4 { TC0_TABLE[(bs - 1) as usize][ia as usize] } else { 0 };
    for l in 0..4 {
        filter4(plane, (idx0 + perp * l) as isize, step as isize, bs, alpha, beta, tc0);
    }
}

/// Filter the 2 chroma lines that correspond to one luma edge segment.
fn chroma_segment(plane: &mut [u8], idx0: i32, step: i32, perp: i32, bs: i32, th: (i32, i32, i32)) {
    if bs == 0 {
        return;
    }
    let (ia, alpha, beta) = th;
    let tc0 = if bs < 4 { TC0_TABLE[(bs - 1) as usize][ia as usize] } else { 0 };
    for l in 0..2 {
        filter_chroma4(plane, (idx0 + perp * l) as isize, step as isize, bs, alpha, beta, tc0);
    }
}

pub fn deblock_picture(dec: &mut Decoder) -> R<()> {
    let wmb = dec.pic.width_mbs;
    let hmb = dec.pic.height_mbs;
    let luma_w = dec.pic.luma_w as i32;
    let chroma_w = luma_w / 2;
    let off_cb = dec.pps.chroma_qp_index_offset;
    let off_cr = dec.pps.second_chroma_qp_index_offset;

    let infos: Vec<MbParam> = dec
        .pic
        .mbs
        .iter()
        .map(|m| {
            let qp = if m.kind == MbKind::IPcm { 0 } else { m.qp as i32 };
            MbParam {
                present: m.present,
                slice: m.slice_id as u32,
                qp,
                qpc: QP_C_MAP[clip3(0, 51, qp + off_cb) as usize],
                qcr: QP_C_MAP[clip3(0, 51, qp + off_cr) as usize],
                t8x8: m.use_8x8,
            }
        })
        .collect();

    for mby in 0..hmb {
        for mbx in 0..wmb {
            let cur_i = (mby * wmb + mbx) as usize;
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
            let top_i = if mby > 0 { Some(cur_i - wmb as usize) } else { None };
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
            let mut bs_v = [[0i32; 4]; 4];
            let mut bs_h = [[0i32; 4]; 4];
            {
                let mbs = &dec.pic.mbs;
                let q = &mbs[cur_i];
                for k in 0..4usize {
                    if k > 0 && cur.t8x8 && k % 2 == 1 {
                        // Edges inside an 8x8 transform block are not
                        // filtered (§8.7).
                        continue;
                    }
                    for s in 0..4usize {
                        if k == 0 {
                            if let Some(li) = left_i {
                                bs_v[0][s] = boundary_strength(&mbs[li], (3, s), q, (0, s), true);
                            }
                            if let Some(ti) = top_i {
                                bs_h[0][s] = boundary_strength(&mbs[ti], (s, 3), q, (s, 0), true);
                            }
                        } else {
                            bs_v[k][s] = boundary_strength(q, (k - 1, s), q, (k, s), false);
                            bs_h[k][s] = boundary_strength(q, (s, k - 1), q, (s, k), false);
                        }
                    }
                }
            }

            let x0 = (mbx * 16) as i32;
            let y0 = (mby * 16) as i32;
            let cx0 = (mbx * 8) as i32;
            let cy0 = (mby * 8) as i32;
            let inner = thresholds(cur.qp, cur.qp, alpha_off, beta_off);
            let inner_cb = thresholds(cur.qpc, cur.qpc, alpha_off, beta_off);
            let inner_cr = thresholds(cur.qcr, cur.qcr, alpha_off, beta_off);

            // ---- Vertical luma edges, left to right ----
            for k in 0..4usize {
                let th = match (k, left_i) {
                    (0, Some(li)) => thresholds(infos[li].qp, cur.qp, alpha_off, beta_off),
                    (0, None) => continue,
                    _ => inner,
                };
                let x = x0 + (k as i32) * 4;
                for s in 0..4usize {
                    let y = y0 + (s as i32) * 4;
                    luma_segment(&mut dec.pic.luma, y * luma_w + x, 1, luma_w, bs_v[k][s], th);
                }
            }

            // ---- Horizontal luma edges, top to bottom ----
            for k in 0..4usize {
                let th = match (k, top_i) {
                    (0, Some(ti)) => thresholds(infos[ti].qp, cur.qp, alpha_off, beta_off),
                    (0, None) => continue,
                    _ => inner,
                };
                let y = y0 + (k as i32) * 4;
                for s in 0..4usize {
                    let x = x0 + (s as i32) * 4;
                    luma_segment(&mut dec.pic.luma, y * luma_w + x, luma_w, 1, bs_h[k][s], th);
                }
            }

            // ---- Chroma edges: the macroblock edge and the one inner
            // edge, which takes the strengths of luma edge 2 ----
            for (ce, k) in [(0usize, 0usize), (1, 2)] {
                let (th_cb, th_cr) = match (k, left_i) {
                    (0, Some(li)) => (
                        thresholds(infos[li].qpc, cur.qpc, alpha_off, beta_off),
                        thresholds(infos[li].qcr, cur.qcr, alpha_off, beta_off),
                    ),
                    (0, None) => continue,
                    _ => (inner_cb, inner_cr),
                };
                let cx = cx0 + (ce as i32) * 4;
                for s in 0..4usize {
                    let cy = cy0 + (s as i32) * 2;
                    chroma_segment(&mut dec.pic.cb, cy * chroma_w + cx, 1, chroma_w, bs_v[k][s], th_cb);
                    chroma_segment(&mut dec.pic.cr, cy * chroma_w + cx, 1, chroma_w, bs_v[k][s], th_cr);
                }
            }
            for (ce, k) in [(0usize, 0usize), (1, 2)] {
                let (th_cb, th_cr) = match (k, top_i) {
                    (0, Some(ti)) => (
                        thresholds(infos[ti].qpc, cur.qpc, alpha_off, beta_off),
                        thresholds(infos[ti].qcr, cur.qcr, alpha_off, beta_off),
                    ),
                    (0, None) => continue,
                    _ => (inner_cb, inner_cr),
                };
                let cy = cy0 + (ce as i32) * 4;
                for s in 0..4usize {
                    let cx = cx0 + (s as i32) * 2;
                    chroma_segment(&mut dec.pic.cb, cy * chroma_w + cx, chroma_w, 1, bs_h[k][s], th_cb);
                    chroma_segment(&mut dec.pic.cr, cy * chroma_w + cx, chroma_w, 1, bs_h[k][s], th_cr);
                }
            }
        }
    }

    Ok(())
}
