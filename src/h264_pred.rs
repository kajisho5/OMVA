// h264_pred.rs — intra prediction + residual reconstruction for the H.264 decoder.

use crate::h264::{tables, Decoder, MbKind};
use crate::{corrupt, R};

#[derive(Clone)]
pub struct MbCoeffs {
    pub luma_dc: [i32; 16],
    pub has_luma_dc: bool,
    pub luma: [[i32; 16]; 16],
    pub luma8: [[i32; 64]; 4],
    pub chroma_dc: [[i32; 4]; 2],
    pub chroma: [[i32; 16]; 8],
}

impl MbCoeffs {
    /// A macroblock without residual, for callers that only need a
    /// reference (skipped macroblocks).
    pub const ZERO: MbCoeffs = MbCoeffs {
        luma_dc: [0; 16],
        has_luma_dc: false,
        luma: [[0; 16]; 16],
        luma8: [[0; 64]; 4],
        chroma_dc: [[0; 4]; 2],
        chroma: [[0; 16]; 8],
    };
}

impl Default for MbCoeffs {
    fn default() -> Self {
        MbCoeffs::ZERO
    }
}


#[inline]
fn clip3(lo: i32, hi: i32, v: i32) -> i32 {
    if v < lo { lo } else if v > hi { hi } else { v }
}

#[inline]
fn clip255(v: i32) -> u8 {
    clip3(0, 255, v) as u8
}

// ---------------------------------------------------------------------
// Pixel plane access
// ---------------------------------------------------------------------

fn read_plane(dec: &Decoder, plane: u8, ax: i32, ay: i32) -> Option<u8> {
    let (buf, w, h): (&Vec<u8>, usize, usize) = match plane {
        0 => (&dec.pic.luma, dec.pic.luma_w, dec.pic.luma_h),
        1 => (&dec.pic.cb, dec.pic.luma_w / 2, dec.pic.luma_h / 2),
        _ => (&dec.pic.cr, dec.pic.luma_w / 2, dec.pic.luma_h / 2),
    };
    if ax < 0 || ay < 0 || ax as usize >= w || ay as usize >= h {
        return None;
    }
    Some(buf[ay as usize * w + ax as usize])
}

/// Add an N x N residual block to the samples already in a plane, with
/// the top-left sample at (x, y). The block lies inside the plane.
#[inline]
fn add_residual<const N: usize>(plane: &mut [u8], w: usize, x: usize, y: usize, res: &[i32]) {
    for (r, line) in res.chunks_exact(N).take(N).enumerate() {
        let start = (y + r) * w + x;
        let row = &mut plane[start..start + N];
        for (d, &v) in row.iter_mut().zip(line) {
            *d = clip255(*d as i32 + v);
        }
    }
}

/// True when every coefficient of a block is zero. Such a block scales
/// and transforms to an all-zero residual, so it can be left out.
#[inline]
fn all_zero(c: &[i32]) -> bool {
    c.iter().all(|&v| v == 0)
}

/// Whether each of the eight macroblocks around the current one may be
/// used for intra prediction, indexed `[dy + 1][dx + 1]`. The answer
/// does not change while one macroblock is reconstructed, so it is
/// derived once per macroblock instead of once per sample.
struct Around {
    ok: [[bool; 3]; 3],
}

fn around(dec: &Decoder, mb_addr: usize) -> Around {
    let mut ok = [[false; 3]; 3];
    for dy in -1..=1i32 {
        for dx in -1..=1i32 {
            if dx == 0 && dy == 0 {
                continue;
            }
            ok[(dy + 1) as usize][(dx + 1) as usize] = match dec.neighbour(mb_addr, dx, dy) {
                None => false,
                // Neighbouring macroblocks in a different slice are
                // unavailable for intra prediction (§6.4.2.1), even though
                // their samples are already reconstructed. With
                // constrained_intra_pred_flag, inter macroblocks are not
                // available either (§8.3.1.2 and following).
                Some(addr) => {
                    dec.pic.mbs[addr].slice_id == dec.slice_id
                        && !(dec.pps.constrained_intra_pred_flag && dec.pic.mbs[addr].kind == MbKind::Inter)
                }
            };
        }
    }
    Around { ok }
}

// Generic neighbour sampler. ox,oy: pixel origin of current macroblock in `plane`.
// mbsize: 16 for luma, 8 for chroma. lx,ly: MB-local coordinates (can be <0 or >=mbsize).
// done: per-block "already reconstructed" flags for blocks of size `gran` (4 or 8)
// inside the current MB (raster order). plane: 0=luma,1=cb,2=cr.
#[inline(always)]
fn samp(
    dec: &Decoder,
    nb: &Around,
    ox: i32,
    oy: i32,
    mbsize: i32,
    lx: i32,
    ly: i32,
    done: &[bool],
    gran: i32,
    plane: u8,
) -> Option<u8> {
    let dx = if lx < 0 { -1 } else if lx >= mbsize { 1 } else { 0 };
    let dy = if ly < 0 { -1 } else if ly >= mbsize { 1 } else { 0 };
    if dx == 0 && dy == 0 {
        let perrow = mbsize / gran;
        let bx = lx / gran;
        let by = ly / gran;
        let b = (by * perrow + bx) as usize;
        if !done.get(b).copied().unwrap_or(false) {
            return None;
        }
    } else if !nb.ok[(dy + 1) as usize][(dx + 1) as usize] {
        return None;
    }
    read_plane(dec, plane, ox + lx, oy + ly)
}

/// Write an N x N block of prediction plus residual, with the top-left
/// sample at (x, y). `pred` holds the prediction with `pstride` values
/// per row, starting at `poff`. The block lies inside the plane.
#[inline]
fn put_block<const N: usize>(
    plane: &mut [u8],
    w: usize,
    x: usize,
    y: usize,
    pred: &[i32],
    pstride: usize,
    poff: usize,
    res: Option<&[i32]>,
) {
    for r in 0..N {
        let start = (y + r) * w + x;
        let row = &mut plane[start..start + N];
        let p = &pred[poff + r * pstride..poff + r * pstride + N];
        match res {
            Some(res) => {
                let line = &res[r * N..r * N + N];
                for ((d, &pv), &rv) in row.iter_mut().zip(p).zip(line) {
                    *d = clip255(pv + rv);
                }
            }
            None => {
                for (d, &pv) in row.iter_mut().zip(p) {
                    *d = clip255(pv);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------
// Dequantization
// ---------------------------------------------------------------------

fn class4(r: usize) -> usize {
    let row = r / 4;
    let col = r % 4;
    if row % 2 == 0 && col % 2 == 0 {
        0
    } else if row % 2 == 1 && col % 2 == 1 {
        1
    } else {
        2
    }
}

/// ITU-T H.264 section 8.5.8 luma-DC scaling (after the inverse
/// Hadamard): d = (f * LevelScale + 2^(5-s)) >> (6-s) with s = qP/6
/// (or an exact left shift when s >= 6).
/// LevelScale = scalingListValue * normAdjust (normAdjust = LEVEL_SCALE_*).
fn dequant_shift(v: i64, qp: i32) -> i32 {
    let s = qp / 6;
    if s < 6 {
        ((v + (1i64 << (5 - s))) >> (6 - s)) as i32
    } else {
        (v << (s - 6)) as i32
    }
}

/// ITU-T H.264 section 8.5.10 scaling for regular (non-DC-block)
/// transform coefficients: d = (level * LevelScale + 2^(3-s)) >> (4-s)
/// with s = qP/6 (or an exact left shift when s >= 4). This carries
/// 4x the gain of the section 8.5.8 DC form above.
fn dequant_shift_res(v: i64, qp: i32) -> i32 {
    let s = qp / 6;
    if s < 4 {
        ((v + (1i64 << (3 - s))) >> (4 - s)) as i32
    } else {
        (v << (s - 4)) as i32
    }
}

/// Chroma DC scaling (section 8.5.9): dcC = (f * LevelScale << (qP/6)) >> 5
/// with NO rounding term (truncating shift). With flat scaling lists this
/// coincides with a rounding form because f * LevelScale is then an exact
/// multiple of the divisor; with custom lists the rounding form is off by
/// one DC step on roughly half the blocks.
fn dequant_shift_chroma_dc(v: i64, qp: i32) -> i32 {
    let s = qp / 6;
    ((v << s) >> 5) as i32
}

fn dequant4x4(levels: &[i32; 16], list: &[u8; 16], qp: i32) -> [i32; 16] {
    let mut d = [0i32; 16];
    let qm = (qp % 6) as usize;
    for i in 0..16 {
        // A zero level scales to zero for every qp (the rounding term is
        // shifted out), so it is left at the initial zero.
        if levels[i] == 0 {
            continue;
        }
        let r = tables::ZIGZAG_4X4[i];
        let cls = class4(r);
        let scale = list[i] as i64 * tables::LEVEL_SCALE_4X4[qm][cls] as i64;
        d[r] = dequant_shift_res(levels[i] as i64 * scale, qp);
    }
    d
}

fn dequant8x8(levels_raster: &[i32; 64], list: &[u8; 64], qp: i32) -> [i32; 64] {
    // §8.5.9/8.5.10 for 8x8 blocks: the dequantisation shift is based on
    // (6 - qp/6), not the (4 - qp/6) of the 4x4 residual path, because the
    // 8x8 LevelScale normalisation differs by a factor of 4.
    let mut d = [0i32; 64];
    let qm = (qp % 6) as usize;
    let s = qp / 6;
    for i in 0..64 {
        let r = tables::ZIGZAG_8X8[i];
        // As in dequant4x4: a zero level scales to zero.
        if levels_raster[r] == 0 {
            continue;
        }
        let scale = list[i] as i64 * tables::LEVEL_SCALE_8X8[qm][r / 8][r % 8] as i64;
        let v = levels_raster[r] as i64 * scale;
        d[r] = if s < 6 {
            ((v + (1i64 << (5 - s))) >> (6 - s)) as i32
        } else {
            (v << (s - 6)) as i32
        };
    }
    d
}

// ---------------------------------------------------------------------
// Transforms
// ---------------------------------------------------------------------

fn hadamard4x4(m: &[i32; 16]) -> [i32; 16] {
    let mut tmp = [0i32; 16];
    for r in 0..4 {
        let a = m[r * 4];
        let b = m[r * 4 + 1];
        let c = m[r * 4 + 2];
        let d = m[r * 4 + 3];
        tmp[r * 4] = a + b + c + d;
        tmp[r * 4 + 1] = a + b - c - d;
        tmp[r * 4 + 2] = a - b - c + d;
        tmp[r * 4 + 3] = a - b + c - d;
    }
    let mut out = [0i32; 16];
    for c in 0..4 {
        let a = tmp[c];
        let b = tmp[4 + c];
        let cc = tmp[8 + c];
        let d = tmp[12 + c];
        out[c] = a + b + cc + d;
        out[4 + c] = a + b - cc - d;
        out[8 + c] = a - b - cc + d;
        out[12 + c] = a - b + cc - d;
    }
    out
}

fn hadamard2x2(m: [i32; 4]) -> [i32; 4] {
    let a = m[0];
    let b = m[1];
    let c = m[2];
    let d = m[3];
    let r0 = [a + b, a - b];
    let r1 = [c + d, c - d];
    [r0[0] + r1[0], r0[1] + r1[1], r0[0] - r1[0], r0[1] - r1[1]]
}

fn idct4x4(d: &[i32; 16]) -> [i32; 16] {
    let mut tmp = [0i32; 16];
    for r in 0..4 {
        let d0 = d[r * 4];
        let d1 = d[r * 4 + 1];
        let d2 = d[r * 4 + 2];
        let d3 = d[r * 4 + 3];
        let e0 = d0 + d2;
        let e1 = d0 - d2;
        let e2 = (d1 >> 1) - d3;
        let e3 = d1 + (d3 >> 1);
        tmp[r * 4] = e0 + e3;
        tmp[r * 4 + 1] = e1 + e2;
        tmp[r * 4 + 2] = e1 - e2;
        tmp[r * 4 + 3] = e0 - e3;
    }
    let mut out = [0i32; 16];
    for c in 0..4 {
        let d0 = tmp[c];
        let d1 = tmp[4 + c];
        let d2 = tmp[8 + c];
        let d3 = tmp[12 + c];
        let e0 = d0 + d2;
        let e1 = d0 - d2;
        let e2 = (d1 >> 1) - d3;
        let e3 = d1 + (d3 >> 1);
        out[c] = (e0 + e3 + 32) >> 6;
        out[4 + c] = (e1 + e2 + 32) >> 6;
        out[8 + c] = (e1 - e2 + 32) >> 6;
        out[12 + c] = (e0 - e3 + 32) >> 6;
    }
    out
}

fn idct8_1d(s: &[i32; 8]) -> [i32; 8] {
    let a0 = s[0] + s[4];
    let a2 = s[0] - s[4];
    let a4 = (s[2] >> 1) - s[6];
    let a6 = (s[6] >> 1) + s[2];

    let b0 = a0 + a6;
    let b2 = a2 + a4;
    let b4 = a2 - a4;
    let b6 = a0 - a6;

    let a1 = -s[3] + s[5] - s[7] - (s[7] >> 1);
    let a3 = s[1] + s[7] - s[3] - (s[3] >> 1);
    let a5 = -s[1] + s[7] + s[5] + (s[5] >> 1);
    let a7 = s[3] + s[5] + s[1] + (s[1] >> 1);

    let b1 = a1 + (a7 >> 2);
    let b7 = a7 - (a1 >> 2);
    let b3 = a3 + (a5 >> 2);
    let b5 = (a3 >> 2) - a5;

    [
        b0 + b7,
        b2 + b5,
        b4 + b3,
        b6 + b1,
        b6 - b1,
        b4 - b3,
        b2 - b5,
        b0 - b7,
    ]
}

fn idct8x8(d: &[i32; 64]) -> [i32; 64] {
    let mut tmp = [0i32; 64];
    for r in 0..8 {
        let mut row = [0i32; 8];
        row.copy_from_slice(&d[r * 8..r * 8 + 8]);
        let o = idct8_1d(&row);
        tmp[r * 8..r * 8 + 8].copy_from_slice(&o);
    }
    let mut out = [0i32; 64];
    for c in 0..8 {
        let mut col = [0i32; 8];
        for r in 0..8 {
            col[r] = tmp[r * 8 + c];
        }
        let o = idct8_1d(&col);
        for r in 0..8 {
            out[r * 8 + c] = (o[r] + 32) >> 6;
        }
    }
    out
}

// ---------------------------------------------------------------------
// Generic directional 4x4 / 8x8 prediction (modes 3..=8)
// ---------------------------------------------------------------------

fn pred_diag(n: i32, top: &[i32], left: &[i32], corner: i32, mode: u8, out: &mut [i32]) {
    let te = |i: i32| -> i32 {
        if i < 0 {
            corner
        } else {
            top[i as usize]
        }
    };
    let le = |i: i32| -> i32 {
        if i < 0 {
            corner
        } else {
            left[i as usize]
        }
    };
    for y in 0..n {
        for x in 0..n {
            let v: i32 = match mode {
                3 => {
                    if x == n - 1 && y == n - 1 {
                        (te(2 * n - 2) + 3 * te(2 * n - 1) + 2) >> 2
                    } else {
                        (te(x + y) + 2 * te(x + y + 1) + te(x + y + 2) + 2) >> 2
                    }
                }
                4 => {
                    if x > y {
                        (te(x - y - 2) + 2 * te(x - y - 1) + te(x - y) + 2) >> 2
                    } else if x < y {
                        (le(y - x - 2) + 2 * le(y - x - 1) + le(y - x) + 2) >> 2
                    } else {
                        (te(0) + 2 * corner + le(0) + 2) >> 2
                    }
                }
                5 => {
                    let z = 2 * x - y;
                    if z >= 0 && z % 2 == 0 {
                        (te(x - (y >> 1) - 1) + te(x - (y >> 1)) + 1) >> 1
                    } else if z > 0 {
                        (te(x - (y >> 1) - 2) + 2 * te(x - (y >> 1) - 1) + te(x - (y >> 1)) + 2) >> 2
                    } else if z == -1 {
                        (le(0) + 2 * corner + te(0) + 2) >> 2
                    } else {
                        (le(y - 2 * x - 1) + 2 * le(y - 2 * x - 2) + le(y - 2 * x - 3) + 2) >> 2
                    }
                }
                6 => {
                    let z = 2 * y - x;
                    if z >= 0 && z % 2 == 0 {
                        (le(y - (x >> 1) - 1) + le(y - (x >> 1)) + 1) >> 1
                    } else if z > 0 {
                        (le(y - (x >> 1) - 2) + 2 * le(y - (x >> 1) - 1) + le(y - (x >> 1)) + 2) >> 2
                    } else if z == -1 {
                        (le(0) + 2 * corner + te(0) + 2) >> 2
                    } else {
                        (te(x - 2 * y - 1) + 2 * te(x - 2 * y - 2) + te(x - 2 * y - 3) + 2) >> 2
                    }
                }
                7 => {
                    if y % 2 == 0 {
                        (te(x + (y >> 1)) + te(x + (y >> 1) + 1) + 1) >> 1
                    } else {
                        (te(x + (y >> 1)) + 2 * te(x + (y >> 1) + 1) + te(x + (y >> 1) + 2) + 2) >> 2
                    }
                }
                8 => {
                    let z = x + 2 * y;
                    let thr = 2 * n - 3;
                    if z < thr {
                        let idx = y + (x >> 1);
                        if z % 2 == 0 {
                            (le(idx) + le(idx + 1) + 1) >> 1
                        } else {
                            (le(idx) + 2 * le(idx + 1) + le(idx + 2) + 2) >> 2
                        }
                    } else if z == thr {
                        (le(n - 2) + 3 * le(n - 1) + 2) >> 2
                    } else {
                        le(n - 1)
                    }
                }
                _ => 0,
            };
            out[(y * n + x) as usize] = v;
        }
    }
}

// ---------------------------------------------------------------------
// Top-level entry point
// ---------------------------------------------------------------------

pub fn reconstruct_mb(dec: &mut Decoder, mb_addr: usize, coeffs: &MbCoeffs) -> R<()> {
    let (mbx_u, mby_u) = dec.mb_xy(mb_addr);
    let mbx = mbx_u as i32;
    let mby = mby_u as i32;

    let qp = dec.pic.mbs[mb_addr].qp;
    let off_cb = dec.pps.chroma_qp_index_offset;
    let off_cr = dec.pps.second_chroma_qp_index_offset;
    let qpc_cb = tables::QP_C_MAP[clip3(0, 51, qp + off_cb) as usize];
    let qpc_cr = tables::QP_C_MAP[clip3(0, 51, qp + off_cr) as usize];
    dec.pic.mbs[mb_addr].qp_cb = qpc_cb;
    dec.pic.mbs[mb_addr].qp_cr = qpc_cr;

    match dec.pic.mbs[mb_addr].kind {
        MbKind::IPcm => return Ok(()),
        MbKind::I16 => recon_i16(dec, mb_addr, mbx, mby, qp, coeffs)?,
        MbKind::INxN => {
            if dec.pic.mbs[mb_addr].use_8x8 {
                recon_i8x8(dec, mb_addr, mbx, mby, qp, coeffs)?;
            } else {
                recon_i4x4(dec, mb_addr, mbx, mby, qp, coeffs)?;
            }
        }
        MbKind::Inter => {
            crate::h264::inter::predict_mb(dec, mb_addr)?;
            if dec.pic.mbs[mb_addr].cbp == 0 {
                return Ok(());
            }
            recon_inter_luma(dec, mb_addr, mbx, mby, qp, coeffs);
            recon_inter_chroma(dec, mbx, mby, qpc_cb, qpc_cr, coeffs);
            return Ok(());
        }
    }

    recon_chroma(dec, mb_addr, mbx, mby, qpc_cb, qpc_cr, coeffs)?;
    Ok(())
}

// ---------------------------------------------------------------------
// I_16x16 luma
// ---------------------------------------------------------------------

fn recon_i16(
    dec: &mut Decoder,
    mb_addr: usize,
    mbx: i32,
    mby: i32,
    qp: i32,
    coeffs: &MbCoeffs,
) -> R<()> {
    let nb = around(dec, mb_addr);
    let ox = mbx * 16;
    let oy = mby * 16;
    let mode = dec.pic.mbs[mb_addr].intra16_mode;
    let done_all = [true; 16]; // whole MB predicted before any part of it is written

    let top_avail = samp(dec, &nb, ox, oy, 16, 0, -1, &done_all, 4, 0).is_some();
    let left_avail = samp(dec, &nb, ox, oy, 16, -1, 0, &done_all, 4, 0).is_some();

    let mut top = [0i32; 16];
    for i in 0..16 {
        top[i] = samp(dec, &nb, ox, oy, 16, i as i32, -1, &done_all, 4, 0)
            .map(|v| v as i32)
            .unwrap_or(0);
    }
    let mut left = [0i32; 16];
    for i in 0..16 {
        left[i] = samp(dec, &nb, ox, oy, 16, -1, i as i32, &done_all, 4, 0)
            .map(|v| v as i32)
            .unwrap_or(0);
    }
    let corner = samp(dec, &nb, ox, oy, 16, -1, -1, &done_all, 4, 0)
        .map(|v| v as i32)
        .unwrap_or(0);

    let mut pred = [0i32; 256];
    match mode {
        0 => {
            if !top_avail {
                return Err(corrupt("invalid_bitstream", "I16 vertical: top unavailable"));
            }
            for y in 0..16 {
                for x in 0..16 {
                    pred[y * 16 + x] = top[x];
                }
            }
        }
        1 => {
            if !left_avail {
                return Err(corrupt("invalid_bitstream", "I16 horizontal: left unavailable"));
            }
            for y in 0..16 {
                for x in 0..16 {
                    pred[y * 16 + x] = left[y];
                }
            }
        }
        2 => {
            let dc = if top_avail && left_avail {
                let s: i32 = top.iter().sum::<i32>() + left.iter().sum::<i32>();
                (s + 16) >> 5
            } else if top_avail {
                (top.iter().sum::<i32>() + 8) >> 4
            } else if left_avail {
                (left.iter().sum::<i32>() + 8) >> 4
            } else {
                128
            };
            for v in pred.iter_mut() {
                *v = dc;
            }
        }
        3 => {
            if !(top_avail && left_avail) {
                return Err(corrupt("invalid_bitstream", "I16 plane: neighbours unavailable"));
            }
            let te = |i: i32| -> i32 { if i < 0 { corner } else { top[i as usize] } };
            let le = |i: i32| -> i32 { if i < 0 { corner } else { left[i as usize] } };
            let mut h = 0i32;
            let mut v = 0i32;
            for xp in 0..8 {
                h += (xp + 1) * (te(8 + xp) - te(6 - xp));
            }
            for yp in 0..8 {
                v += (yp + 1) * (le(8 + yp) - le(6 - yp));
            }
            let a = 16 * (le(15) + te(15));
            let b = (5 * h + 32) >> 6;
            let c = (5 * v + 32) >> 6;
            for y in 0..16i32 {
                for x in 0..16i32 {
                    pred[(y * 16 + x) as usize] =
                        clip3(0, 255, (a + b * (x - 7) + c * (y - 7) + 16) >> 5);
                }
            }
        }
        _ => return Err(corrupt("invalid_bitstream", "invalid intra16 mode")),
    }

    // DC transform (section 8.5.8): inverse Hadamard of the raw levels,
    // then the section 8.5.10 scaling with the (0,0) LevelScale.
    let mut dcraster = [0i32; 16];
    for i in 0..16 {
        let r = tables::ZIGZAG_4X4[i];
        dcraster[r] = coeffs.luma_dc[i];
    }
    let h = hadamard4x4(&dcraster);
    let ls00 = tables::LEVEL_SCALE_4X4[(qp % 6) as usize][0] as i64;
    let list0 = dec_list0(dec) as i64;
    let mut dcres = [0i32; 16];
    for i in 0..16 {
        dcres[i] = dequant_shift(h[i] as i64 * list0 * ls00, qp);
    }

    let list = dec.scaling.l4[0];
    let w = dec.pic.luma_w;
    for b in 0..16 {
        let col = b % 4;
        let row = b / 4;
        let bx = ox + col as i32 * 4;
        let by = oy + row as i32 * 4;
        let poff = row * 4 * 16 + col * 4;
        let mut d = if all_zero(&coeffs.luma[b]) { [0i32; 16] } else { dequant4x4(&coeffs.luma[b], &list, qp) };
        d[0] = dcres[b];
        // An all-zero block transforms to an all-zero residual.
        if all_zero(&d) {
            put_block::<4>(&mut dec.pic.luma, w, bx as usize, by as usize, &pred, 16, poff, None);
        } else {
            let res = idct4x4(&d);
            put_block::<4>(&mut dec.pic.luma, w, bx as usize, by as usize, &pred, 16, poff, Some(&res));
        }
    }
    Ok(())
}

fn dec_list0(dec: &Decoder) -> u8 {
    dec.scaling.l4[0][0]
}

// ---------------------------------------------------------------------
// Intra_4x4 luma
// ---------------------------------------------------------------------

fn recon_i4x4(
    dec: &mut Decoder,
    mb_addr: usize,
    mbx: i32,
    mby: i32,
    qp: i32,
    coeffs: &MbCoeffs,
) -> R<()> {
    let nb = around(dec, mb_addr);
    let ox = mbx * 16;
    let oy = mby * 16;
    let mut done = [false; 16];

    // Blocks are reconstructed in H.264 block-index order (quadrant-grouped),
    // not raster order: availability of neighbouring samples (notably the
    // top-right block of blocks (1,1) and (1,3)) depends on it.
    const SPEC_ORDER: [usize; 16] = [0, 1, 4, 5, 2, 3, 6, 7, 8, 9, 12, 13, 10, 11, 14, 15];
    for b in SPEC_ORDER {
        let col = (b % 4) as i32;
        let row = (b / 4) as i32;
        let bx = col * 4;
        let by = row * 4;
        let mode = dec.pic.mbs[mb_addr].intra4_modes[b];

        let top_avail = samp(dec, &nb, ox, oy, 16, bx, by - 1, &done, 4, 0).is_some();
        let left_avail = samp(dec, &nb, ox, oy, 16, bx - 1, by, &done, 4, 0).is_some();
        let tr_avail = samp(dec, &nb, ox, oy, 16, bx + 4, by - 1, &done, 4, 0).is_some();

        let mut top = [0i32; 4];
        for i in 0..4 {
            top[i] = samp(dec, &nb, ox, oy, 16, bx + i as i32, by - 1, &done, 4, 0)
                .map(|v| v as i32)
                .unwrap_or(0);
        }
        let mut left = [0i32; 4];
        for i in 0..4 {
            left[i] = samp(dec, &nb, ox, oy, 16, bx - 1, by + i as i32, &done, 4, 0)
                .map(|v| v as i32)
                .unwrap_or(0);
        }
        let corner = samp(dec, &nb, ox, oy, 16, bx - 1, by - 1, &done, 4, 0)
            .map(|v| v as i32)
            .unwrap_or(0);
        let mut topright = [0i32; 4];
        if tr_avail {
            for i in 0..4 {
                topright[i] = samp(dec, &nb, ox, oy, 16, bx + 4 + i as i32, by - 1, &done, 4, 0)
                    .map(|v| v as i32)
                    .unwrap_or(top[3]);
            }
        } else {
            for i in 0..4 {
                topright[i] = top[3];
            }
        }
        let topfull = [top[0], top[1], top[2], top[3], topright[0], topright[1], topright[2], topright[3]];

        let mut pred = [0i32; 16];
        match mode {
            0 => {
                if !top_avail {
                    return Err(corrupt("invalid_bitstream", "4x4 vertical: top unavailable"));
                }
                for y in 0..4 {
                    for x in 0..4 {
                        pred[y * 4 + x] = top[x];
                    }
                }
            }
            1 => {
                if !left_avail {
                    return Err(corrupt("invalid_bitstream", "4x4 horizontal: left unavailable"));
                }
                for y in 0..4 {
                    for x in 0..4 {
                        pred[y * 4 + x] = left[y];
                    }
                }
            }
            2 => {
                let dc = if top_avail && left_avail {
                    (top.iter().sum::<i32>() + left.iter().sum::<i32>() + 4) >> 3
                } else if top_avail {
                    (top.iter().sum::<i32>() + 2) >> 2
                } else if left_avail {
                    (left.iter().sum::<i32>() + 2) >> 2
                } else {
                    128
                };
                for v in pred.iter_mut() {
                    *v = dc;
                }
            }
            3..=8 => {
                pred_diag(4, &topfull, &left, corner, mode, &mut pred);
            }
            _ => return Err(corrupt("invalid_bitstream", "invalid intra4x4 mode")),
        }

        let w = dec.pic.luma_w;
        let (px, py) = ((ox + bx) as usize, (oy + by) as usize);
        if all_zero(&coeffs.luma[b]) {
            put_block::<4>(&mut dec.pic.luma, w, px, py, &pred, 4, 0, None);
        } else {
            let list = dec.scaling.l4[0];
            let d = dequant4x4(&coeffs.luma[b], &list, qp);
            let res = idct4x4(&d);
            put_block::<4>(&mut dec.pic.luma, w, px, py, &pred, 4, 0, Some(&res));
        }
        done[b] = true;
    }
    Ok(())
}

// ---------------------------------------------------------------------
// Intra_8x8 luma
// ---------------------------------------------------------------------

fn recon_i8x8(
    dec: &mut Decoder,
    mb_addr: usize,
    mbx: i32,
    mby: i32,
    qp: i32,
    coeffs: &MbCoeffs,
) -> R<()> {
    let nb = around(dec, mb_addr);
    let ox = mbx * 16;
    let oy = mby * 16;
    let mut done = [false; 4];

    for q in 0..4usize {
        let qx = (q % 2) as i32;
        let qy = (q / 2) as i32;
        let bx = qx * 8;
        let by = qy * 8;
        let mode = dec.pic.mbs[mb_addr].intra8_modes[q];

        let tl_avail = samp(dec, &nb, ox, oy, 16, bx - 1, by - 1, &done, 8, 0).is_some();
        let t_avail = samp(dec, &nb, ox, oy, 16, bx, by - 1, &done, 8, 0).is_some();
        let tr_avail = samp(dec, &nb, ox, oy, 16, bx + 8, by - 1, &done, 8, 0).is_some();
        let l_avail = samp(dec, &nb, ox, oy, 16, bx - 1, by, &done, 8, 0).is_some();

        let mut raw_t = [0i32; 16];
        for i in 0..8 {
            raw_t[i] = if t_avail {
                samp(dec, &nb, ox, oy, 16, bx + i as i32, by - 1, &done, 8, 0)
                    .map(|v| v as i32)
                    .unwrap_or(0)
            } else {
                0
            };
        }
        for i in 8..16 {
            raw_t[i] = if tr_avail {
                samp(dec, &nb, ox, oy, 16, bx + i as i32, by - 1, &done, 8, 0)
                    .map(|v| v as i32)
                    .unwrap_or(raw_t[7])
            } else if t_avail {
                raw_t[7]
            } else {
                0
            };
        }
        let mut raw_l = [0i32; 8];
        for i in 0..8 {
            raw_l[i] = if l_avail {
                samp(dec, &nb, ox, oy, 16, bx - 1, by + i as i32, &done, 8, 0)
                    .map(|v| v as i32)
                    .unwrap_or(0)
            } else {
                0
            };
        }
        let raw_tl = if tl_avail {
            samp(dec, &nb, ox, oy, 16, bx - 1, by - 1, &done, 8, 0)
                .map(|v| v as i32)
                .unwrap_or(0)
        } else {
            0
        };

        // §8.3.2.2 reference-sample filtering. T[0] is the corner, T[1..17]
        // the top and top-right samples; L[0] is the corner, L[1..9] the
        // left samples. Boundary samples are extrapolated by duplication
        // (3 * last), never by fetching the sample below the block.
        let mut ft = [0i32; 17];
        let mut fl = [0i32; 9];
        ft[0] = raw_tl;
        fl[0] = raw_tl;
        for i in 0..16 {
            ft[1 + i] = raw_t[i];
        }
        for i in 0..8 {
            fl[1 + i] = raw_l[i];
        }
        // All three stages read the RAW snapshots (rt/rl), as in the spec
        // process: the filtered corner does not feed the other filters.
        let rt = ft;
        let rl = fl;
        if t_avail {
            ft[1] = if tl_avail {
                (rt[0] + 2 * rt[1] + rt[2] + 2) >> 2
            } else {
                (3 * rt[1] + rt[2] + 2) >> 2
            };
            for x in 1..15 {
                ft[1 + x] = (rt[x] + 2 * rt[1 + x] + rt[2 + x] + 2) >> 2;
            }
            ft[16] = (rt[15] + 3 * rt[16] + 2) >> 2;
        }
        if tl_avail {
            let c = if t_avail && l_avail {
                (rt[1] + 2 * rt[0] + rl[1] + 2) >> 2
            } else if t_avail {
                (3 * rt[0] + rt[1] + 2) >> 2
            } else if l_avail {
                (3 * rt[0] + rl[1] + 2) >> 2
            } else {
                rt[0]
            };
            ft[0] = c;
            fl[0] = c;
        }
        if l_avail {
            fl[1] = if tl_avail {
                (rl[0] + 2 * rl[1] + rl[2] + 2) >> 2
            } else {
                (3 * rl[1] + rl[2] + 2) >> 2
            };
            for y in 1..7 {
                fl[1 + y] = (rl[y] + 2 * rl[1 + y] + rl[2 + y] + 2) >> 2;
            }
            fl[8] = (rl[7] + 3 * rl[8] + 2) >> 2;
        }
        let f_tl = ft[0];
        let mut f_t = [0i32; 16];
        f_t.copy_from_slice(&ft[1..17]);
        let mut f_l = [0i32; 8];
        f_l.copy_from_slice(&fl[1..9]);

        let mut pred = [0i32; 64];
        match mode {
            0 => {
                for y in 0..8 {
                    for x in 0..8 {
                        pred[y * 8 + x] = f_t[x];
                    }
                }
            }
            1 => {
                for y in 0..8 {
                    for x in 0..8 {
                        pred[y * 8 + x] = f_l[y];
                    }
                }
            }
            2 => {
                let val = if t_avail && l_avail {
                    let st: i32 = f_t[0..8].iter().sum();
                    let sl: i32 = f_l.iter().sum();
                    (st + sl + 8) >> 4
                } else if t_avail {
                    let st: i32 = f_t[0..8].iter().sum();
                    (st + 4) >> 3
                } else if l_avail {
                    let sl: i32 = f_l.iter().sum();
                    (sl + 4) >> 3
                } else {
                    128
                };
                for i in 0..64 {
                    pred[i] = val;
                }
            }
            _ => {
                pred_diag(8, &f_t, &f_l, f_tl, mode, &mut pred);
            }
        }

        let w = dec.pic.luma_w;
        let (px, py) = ((ox + bx) as usize, (oy + by) as usize);
        if all_zero(&coeffs.luma8[q]) {
            put_block::<8>(&mut dec.pic.luma, w, px, py, &pred, 8, 0, None);
        } else {
            let list = dec.scaling.l8[0];
            let d = dequant8x8(&coeffs.luma8[q], &list, qp);
            let res = idct8x8(&d);
            put_block::<8>(&mut dec.pic.luma, w, px, py, &pred, 8, 0, Some(&res));
        }
        done[q] = true;
    }
    Ok(())
}

/// Inter luma residual (§8.5): the prediction samples are already in the
/// picture; the residual is added on top. Inter blocks use the inter
/// scaling lists and have no separate luma DC transform.
fn recon_inter_luma(dec: &mut Decoder, mb_addr: usize, mbx: i32, mby: i32, qp: i32, coeffs: &MbCoeffs) {
    let ox = mbx as usize * 16;
    let oy = mby as usize * 16;
    let w = dec.pic.luma_w;
    let cbp = dec.pic.mbs[mb_addr].cbp;
    if dec.pic.mbs[mb_addr].use_8x8 {
        let list = dec.scaling.l8[1];
        for q in 0..4usize {
            if cbp & (1 << q) == 0 || all_zero(&coeffs.luma8[q]) {
                continue;
            }
            let bx = (q % 2) * 8;
            let by = (q / 2) * 8;
            let d = dequant8x8(&coeffs.luma8[q], &list, qp);
            let res = idct8x8(&d);
            add_residual::<8>(&mut dec.pic.luma, w, ox + bx, oy + by, &res);
        }
    } else {
        let list = dec.scaling.l4[3];
        for b in 0..16usize {
            let q = (b / 8) * 2 + (b % 4) / 2;
            if cbp & (1 << q) == 0 || all_zero(&coeffs.luma[b]) {
                continue;
            }
            let bx = (b % 4) * 4;
            let by = (b / 4) * 4;
            let d = dequant4x4(&coeffs.luma[b], &list, qp);
            let res = idct4x4(&d);
            add_residual::<4>(&mut dec.pic.luma, w, ox + bx, oy + by, &res);
        }
    }
}

/// Chroma residual of an inter macroblock: the prediction samples are
/// already in the picture and no neighbouring sample is needed.
fn recon_inter_chroma(dec: &mut Decoder, mbx: i32, mby: i32, qp_cb: i32, qp_cr: i32, coeffs: &MbCoeffs) {
    let cox = mbx as usize * 8;
    let coy = mby as usize * 8;
    let cw = dec.pic.luma_w / 2;
    for c in 0..2usize {
        if all_zero(&coeffs.chroma_dc[c]) && coeffs.chroma[c * 4..c * 4 + 4].iter().all(|b| all_zero(b)) {
            continue;
        }
        let qp_c = if c == 0 { qp_cb } else { qp_cr };
        // Scaling lists 4/5 are Inter Cb/Cr.
        let list = dec.scaling.l4[4 + c];
        let hraw = hadamard2x2(coeffs.chroma_dc[c]);
        let ls00c = tables::LEVEL_SCALE_4X4[(qp_c % 6) as usize][0] as i64;
        let plane = if c == 0 { &mut dec.pic.cb } else { &mut dec.pic.cr };
        for b in 0..4usize {
            let mut d = dequant4x4(&coeffs.chroma[c * 4 + b], &list, qp_c);
            d[0] = dequant_shift_chroma_dc(hraw[b] as i64 * list[0] as i64 * ls00c, qp_c);
            if all_zero(&d) {
                continue;
            }
            let res = idct4x4(&d);
            add_residual::<4>(plane, cw, cox + (b % 2) * 4, coy + (b / 2) * 4, &res);
        }
    }
}

fn recon_chroma(
    dec: &mut Decoder,
    mb_addr: usize,
    mbx: i32,
    mby: i32,
    qp_cb: i32,
    qp_cr: i32,
    coeffs: &MbCoeffs,
) -> R<()> {
    let nb = around(dec, mb_addr);
    let cox = mbx * 8;
    let coy = mby * 8;
    let mode = dec.pic.mbs[mb_addr].chroma_mode;
    let inter = dec.pic.mbs[mb_addr].kind == MbKind::Inter;

    for c in 0..2usize {
        let plane: u8 = if c == 0 { 1 } else { 2 };
        let qp_c = if c == 0 { qp_cb } else { qp_cr };
        // Scaling lists 1/2 are Intra Cb/Cr, 4/5 are Inter Cb/Cr.
        let list = dec.scaling.l4[if inter { 4 + c } else { 1 + c }];

        let done_any = [true; 4];
        let top_avail = samp(dec, &nb, cox, coy, 8, 0, -1, &done_any, 4, plane).is_some();
        let left_avail = samp(dec, &nb, cox, coy, 8, -1, 0, &done_any, 4, plane).is_some();
        let corner_avail = samp(dec, &nb, cox, coy, 8, -1, -1, &done_any, 4, plane).is_some();

        let mut top = [0i32; 8];
        for i in 0..8 {
            top[i] = samp(dec, &nb, cox, coy, 8, i as i32, -1, &done_any, 4, plane)
                .map(|v| v as i32)
                .unwrap_or(0);
        }
        let mut left = [0i32; 8];
        for i in 0..8 {
            left[i] = samp(dec, &nb, cox, coy, 8, -1, i as i32, &done_any, 4, plane)
                .map(|v| v as i32)
                .unwrap_or(0);
        }
        let corner = if corner_avail {
            samp(dec, &nb, cox, coy, 8, -1, -1, &done_any, 4, plane)
                .map(|v| v as i32)
                .unwrap_or(0)
        } else {
            0
        };

        let mut pred = [0i32; 64];
        if inter {
            // The inter prediction samples are already in the picture.
            for y in 0..8i32 {
                for x in 0..8i32 {
                    pred[(y * 8 + x) as usize] = read_plane(dec, plane, cox + x, coy + y).unwrap_or(0) as i32;
                }
            }
        }
        match if inter { 255 } else { mode } {
            0 => {
                for qy in 0..2 {
                    for qx in 0..2 {
                        let mut st = 0i32;
                        let mut sl = 0i32;
                        for i in 0..4 {
                            st += top[qx * 4 + i];
                            sl += left[qy * 4 + i];
                        }
                        // §8.3.4.1: the diagonal sub-blocks average the top and
                        // left segments; the top-right sub-block prefers the
                        // top segment alone, the bottom-left the left alone.
                        let val = if (qx == 0 && qy == 0) || (qx == 1 && qy == 1) {
                            if top_avail && left_avail {
                                (st + sl + 4) >> 3
                            } else if top_avail {
                                (st + 2) >> 2
                            } else if left_avail {
                                (sl + 2) >> 2
                            } else {
                                128
                            }
                        } else if qx == 1 {
                            if top_avail {
                                (st + 2) >> 2
                            } else if left_avail {
                                (sl + 2) >> 2
                            } else {
                                128
                            }
                        } else if left_avail {
                            (sl + 2) >> 2
                        } else if top_avail {
                            (st + 2) >> 2
                        } else {
                            128
                        };
                        for y in 0..4 {
                            for x in 0..4 {
                                pred[(qy * 4 + y) * 8 + (qx * 4 + x)] = val;
                            }
                        }
                    }
                }
            }
            1 => {
                for y in 0..8 {
                    for x in 0..8 {
                        pred[y * 8 + x] = left[y];
                    }
                }
            }
            2 => {
                for y in 0..8 {
                    for x in 0..8 {
                        pred[y * 8 + x] = top[x];
                    }
                }
            }
            3 => {
                let t = |k: i32| -> i32 {
                    if k == -1 { corner } else { top[k as usize] }
                };
                let l = |k: i32| -> i32 {
                    if k == -1 { corner } else { left[k as usize] }
                };
                let mut h = 0i32;
                let mut v = 0i32;
                for i in 0..4i32 {
                    h += (i + 1) * (t(4 + i) - t(2 - i));
                    v += (i + 1) * (l(4 + i) - l(2 - i));
                }
                let a = 16 * (l(7) + t(7));
                let b = (34 * h + 32) >> 6;
                let cc = (34 * v + 32) >> 6;
                for y in 0..8i32 {
                    for x in 0..8i32 {
                        let p = (a + b * (x - 3) + cc * (y - 3) + 16) >> 5;
                        pred[(y * 8 + x) as usize] = clip3(0, 255, p);
                    }
                }
            }
            _ => {}
        }

        let hraw = hadamard2x2(coeffs.chroma_dc[c]);
        let ls00c = tables::LEVEL_SCALE_4X4[(qp_c % 6) as usize][0] as i64;
        let mut h = [0i32; 4];
        for i in 0..4 {
            h[i] = dequant_shift_chroma_dc(hraw[i] as i64 * list[0] as i64 * ls00c, qp_c);
        }

        for b in 0..4usize {
            let bx = b % 2;
            let by = b / 2;
            let lv = &coeffs.chroma[c * 4 + b];
            let mut d = if all_zero(lv) { [0i32; 16] } else { dequant4x4(lv, &list, qp_c) };
            d[0] = h[b];
            let cw = dec.pic.luma_w / 2;
            let (px, py) = (cox as usize + bx * 4, coy as usize + by * 4);
            let buf = if plane == 1 { &mut dec.pic.cb } else { &mut dec.pic.cr };
            let poff = by * 4 * 8 + bx * 4;
            if all_zero(&d) {
                put_block::<4>(buf, cw, px, py, &pred, 8, poff, None);
            } else {
                let res = idct4x4(&d);
                put_block::<4>(buf, cw, px, py, &pred, 8, poff, Some(&res));
            }
        }
    }
    Ok(())
}
