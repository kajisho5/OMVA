//! H.264 in-loop deblocking filter (ITU-T H.264 §8.7).
//! 4:2:0, 8-bit, intra-only pictures.

use crate::h264::Decoder;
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
        1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 3, 3, 3, 3, 4, 4, 5, 5, 6, 7, 8, 8,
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

fn filter_luma_edge(
    plane: &mut [u8],
    idx0: i32,
    step: i32,
    perp: i32,
    lines: i32,
    bs: i32,
    ia: i32,
    alpha: i32,
    beta: i32,
) {
    let tc0 = if bs < 4 { TC0_TABLE[(bs - 1) as usize][ia as usize] } else { 0 };
    for l in 0..lines {
        let idx = idx0 + perp * l;
        filter4(plane, idx as isize, step as isize, bs, alpha, beta, tc0);
    }
}

fn filter_chroma_edge(
    plane: &mut [u8],
    idx0: i32,
    step: i32,
    perp: i32,
    lines: i32,
    bs: i32,
    ia: i32,
    alpha: i32,
    beta: i32,
) {
    let tc0 = if bs < 4 { TC0_TABLE[(bs - 1) as usize][ia as usize] } else { 0 };
    for l in 0..lines {
        let idx = idx0 + perp * l;
        filter_chroma4(plane, idx as isize, step as isize, bs, alpha, beta, tc0);
    }
}

#[derive(Clone, Copy)]
struct MbParam {
    present: bool,
    slice: u32,
    qp: i32,
    qpc: i32,
    qcr: i32,
    t8x8: bool,
}

pub fn deblock_picture(dec: &mut Decoder) -> R<()> {
    if dec.deblock_idc == 1 {
        return Ok(());
    }
    let idc = dec.deblock_idc;
    let alpha_off = dec.alpha_c0_offset as i32;
    let beta_off = dec.beta_offset as i32;

    let wmb = dec.pic.width_mbs;
    let hmb = dec.pic.height_mbs;
    let luma_w = dec.pic.luma_w as i32;
    let chroma_w = luma_w / 2;

    let infos: Vec<MbParam> = dec
        .pic
        .mbs
        .iter()
        .map(|m| MbParam {
            present: m.present,
            slice: m.slice_id as u32,
            qp: m.qp as i32,
            qpc: m.qp_cb as i32,
            qcr: m.qp_cr as i32,
            t8x8: m.use_8x8,
        })
        .collect();

    for mby in 0..hmb {
        for mbx in 0..wmb {
            let cur_i = mby * wmb + mbx;
            let cur = infos[cur_i as usize];
            if !cur.present {
                continue;
            }

            // ---- Vertical luma edges ----
            if mbx > 0 {
                let left = infos[(cur_i - 1) as usize];
                if left.present && !(idc == 2 && left.slice != cur.slice) {
                    let (ia, alpha, beta) = thresholds(left.qp, cur.qp, alpha_off, beta_off);
                    let x = (mbx * 16) as i32;
                    let y0 = (mby * 16) as i32;
                    filter_luma_edge(&mut dec.pic.luma, y0 * luma_w + x, 1, luma_w, 16, 4, ia, alpha, beta);
                }
            }
            for k in 1..4 {
                // For transform_8x8 macroblocks the internal 4x4 edges
                // inside an 8x8 block are not filtered (§8.7.1).
                if cur.t8x8 && k % 2 == 1 {
                    continue;
                }
                let x = (mbx * 16 + k * 4) as i32;
                let y0 = (mby * 16) as i32;
                let (ia, alpha, beta) = thresholds(cur.qp, cur.qp, alpha_off, beta_off);
                filter_luma_edge(&mut dec.pic.luma, y0 * luma_w + x, 1, luma_w, 16, 3, ia, alpha, beta);
            }

            // ---- Horizontal luma edges ----
            if mby > 0 {
                let top = infos[(cur_i - wmb) as usize];
                if top.present && !(idc == 2 && top.slice != cur.slice) {
                    let (ia, alpha, beta) = thresholds(top.qp, cur.qp, alpha_off, beta_off);
                    let x0 = (mbx * 16) as i32;
                    let y = (mby * 16) as i32;
                    filter_luma_edge(&mut dec.pic.luma, y * luma_w + x0, luma_w, 1, 16, 4, ia, alpha, beta);
                }
            }
            for k in 1..4 {
                if cur.t8x8 && k % 2 == 1 {
                    continue;
                }
                let y = (mby * 16 + k * 4) as i32;
                let x0 = (mbx * 16) as i32;
                let (ia, alpha, beta) = thresholds(cur.qp, cur.qp, alpha_off, beta_off);
                filter_luma_edge(&mut dec.pic.luma, y * luma_w + x0, luma_w, 1, 16, 3, ia, alpha, beta);
            }

            // ---- Chroma vertical edges ----
            if mbx > 0 {
                let left = infos[(cur_i - 1) as usize];
                if left.present && !(idc == 2 && left.slice != cur.slice) {
                    let cx = (mbx * 8) as i32;
                    let cy0 = (mby * 8) as i32;
                    let (ia, alpha, beta) = thresholds(left.qpc, cur.qpc, alpha_off, beta_off);
                    filter_chroma_edge(&mut dec.pic.cb, cy0 * chroma_w + cx, 1, chroma_w, 8, 4, ia, alpha, beta);
                    let (ia, alpha, beta) = thresholds(left.qcr, cur.qcr, alpha_off, beta_off);
                    filter_chroma_edge(&mut dec.pic.cr, cy0 * chroma_w + cx, 1, chroma_w, 8, 4, ia, alpha, beta);
                }
            }
            {
                let cx = (mbx * 8 + 4) as i32;
                let cy0 = (mby * 8) as i32;
                let (ia, alpha, beta) = thresholds(cur.qpc, cur.qpc, alpha_off, beta_off);
                filter_chroma_edge(&mut dec.pic.cb, cy0 * chroma_w + cx, 1, chroma_w, 8, 3, ia, alpha, beta);
                let (ia, alpha, beta) = thresholds(cur.qcr, cur.qcr, alpha_off, beta_off);
                filter_chroma_edge(&mut dec.pic.cr, cy0 * chroma_w + cx, 1, chroma_w, 8, 3, ia, alpha, beta);
            }

            // ---- Chroma horizontal edges ----
            if mby > 0 {
                let top = infos[(cur_i - wmb) as usize];
                if top.present && !(idc == 2 && top.slice != cur.slice) {
                    let cx0 = (mbx * 8) as i32;
                    let cy = (mby * 8) as i32;
                    let (ia, alpha, beta) = thresholds(top.qpc, cur.qpc, alpha_off, beta_off);
                    filter_chroma_edge(&mut dec.pic.cb, cy * chroma_w + cx0, chroma_w, 1, 8, 4, ia, alpha, beta);
                    let (ia, alpha, beta) = thresholds(top.qcr, cur.qcr, alpha_off, beta_off);
                    filter_chroma_edge(&mut dec.pic.cr, cy * chroma_w + cx0, chroma_w, 1, 8, 4, ia, alpha, beta);
                }
            }
            {
                let cx0 = (mbx * 8) as i32;
                let cy = (mby * 8 + 4) as i32;
                let (ia, alpha, beta) = thresholds(cur.qpc, cur.qpc, alpha_off, beta_off);
                filter_chroma_edge(&mut dec.pic.cb, cy * chroma_w + cx0, chroma_w, 1, 8, 3, ia, alpha, beta);
                let (ia, alpha, beta) = thresholds(cur.qcr, cur.qcr, alpha_off, beta_off);
                filter_chroma_edge(&mut dec.pic.cr, cy * chroma_w + cx0, chroma_w, 1, 8, 3, ia, alpha, beta);
            }
        }
    }

    Ok(())
}
