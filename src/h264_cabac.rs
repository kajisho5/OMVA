//! CABAC entropy decoder for H.264 I-slices (4:2:0, 8-bit, intra only).
//! Best-effort implementation of ITU-T H.264 §7.3.5 / §9.3.

use crate::h264::{Decoder, MbInfo, MbKind};
use crate::h264::pred::MbCoeffs;
use crate::h264::tables::{
    ZIGZAG_8X8, RANGE_TAB_LPS, TRANS_IDX_MPS, TRANS_IDX_LPS, CABAC_INIT_I,
};
use crate::{R, corrupt};

// ---------------------------------------------------------------------
// significant/last ctxIdxInc tables for the 8x8 (luma 8x8) block category
// ---------------------------------------------------------------------
const SIG_8X8: [u8; 63] = [
    0, 1, 2, 3, 4, 5, 5, 4, 4, 3, 3, 4, 4, 4, 5, 5,
    4, 4, 4, 4, 3, 3, 6, 7, 7, 7, 8, 9, 10, 9, 8, 7,
    7, 6, 11, 12, 13, 11, 6, 7, 8, 9, 14, 10, 9, 8, 6, 11,
    12, 13, 11, 6, 9, 14, 10, 9, 11, 12, 13, 11, 14, 10, 12,
];
const LAST_8X8: [u8; 63] = [
    0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2,
    3, 3, 3, 3, 3, 3, 3, 3, 4, 4, 4, 4, 4, 4, 4, 4, 5, 5, 5, 5, 6, 6, 6, 6, 7, 7, 7, 7, 8, 8, 8,
];

// ctxIdx offsets
const CTX_MB_TYPE: usize = 3;
const CTX_PREV_INTRA: usize = 68;
const CTX_CHROMA_MODE0: usize = 64;
const CTX_CHROMA_MODE_CONT: usize = 67;
const CTX_CBP_LUMA: usize = 73;
const CTX_CBP_CHROMA0: usize = 77;
const CTX_CBP_CHROMA1: usize = 81;
const CTX_QP_DELTA0: usize = 60;
const CTX_QP_DELTA1: usize = 62;
const CTX_QP_DELTA2: usize = 63;
const CTX_TRANSFORM8X8: usize = 399;

// Residual-block context bases by block category (spec §9.3.3.1.1.8/9,
// Tables 9-34..9-43): cat 0 = I_16x16 luma DC, 1 = I_16x16 luma AC,
// 2 = luma 4x4, 3 = chroma DC, 4 = chroma AC, 5 = luma 8x8 (no
// coded_block_flag is signalled for cat 5).
const CBF_BASE: [usize; 5] = [85, 89, 93, 97, 101];
const SIG_BASE: [usize; 6] = [105, 120, 134, 149, 152, 402];
const LAST_BASE: [usize; 6] = [166, 181, 195, 210, 213, 417];
const ABS_BASE: [usize; 6] = [227, 237, 247, 257, 266, 426];

fn clip3(lo: i32, hi: i32, v: i32) -> i32 {
    if v < lo { lo } else if v > hi { hi } else { v }
}

// ---------------------------------------------------------------------
// Arithmetic engine
// ---------------------------------------------------------------------
pub struct CabacEngine<'a> {
    data: &'a [u8],
    bit_pos: usize,
    range: u32,
    offset: u32,
    state: [u8; 460],
    mps: [u8; 460],
    pending_terminate: bool,
}

impl<'a> CabacEngine<'a> {
    pub fn new(data: &'a [u8], byte_pos: usize, slice_qp: i32) -> R<Self> {
        let mut state = [0u8; 460];
        let mut mps = [0u8; 460];
        for i in 0..460 {
            let (m, n) = CABAC_INIT_I[i];
            let pre = clip3(1, 126, ((m as i32 * clip3(0, 51, slice_qp)) >> 4) + n as i32);
            if pre <= 63 {
                state[i] = (63 - pre) as u8;
                mps[i] = 0;
            } else {
                state[i] = (pre - 64) as u8;
                mps[i] = 1;
            }
        }
        let mut eng = CabacEngine {
            data,
            bit_pos: byte_pos * 8,
            range: 510,
            offset: 0,
            state,
            mps,
            pending_terminate: false,
        };
        for _ in 0..9 {
            let b = eng.next_bit();
            eng.offset = (eng.offset << 1) | b;
        }
        Ok(eng)
    }

    pub fn reinit_after_pcm(&mut self, data: &'a [u8], byte_pos: usize) -> R<()> {
        self.data = data;
        self.bit_pos = byte_pos * 8;
        self.range = 510;
        self.offset = 0;
        for _ in 0..9 {
            let b = self.next_bit();
            self.offset = (self.offset << 1) | b;
        }
        self.pending_terminate = true;
        Ok(())
    }

    fn next_bit(&mut self) -> u32 {
        let byte = self.bit_pos / 8;
        let bit = 7 - (self.bit_pos % 8);
        let b = if byte < self.data.len() {
            (self.data[byte] >> bit) & 1
        } else {
            0
        };
        self.bit_pos += 1;
        b as u32
    }

    fn decode_bin(&mut self, ctx: usize) -> u32 {
        let q = ((self.range >> 6) & 3) as usize;
        let st = self.state[ctx] as usize;
        let lps = RANGE_TAB_LPS[st][q] as u32;
        self.range -= lps;
        let bin: u32;
        if self.offset >= self.range {
            bin = (1 - self.mps[ctx]) as u32;
            self.offset -= self.range;
            self.range = lps;
            if self.state[ctx] == 0 {
                self.mps[ctx] = 1 - self.mps[ctx];
            }
            self.state[ctx] = TRANS_IDX_LPS[st];
        } else {
            bin = self.mps[ctx] as u32;
            self.state[ctx] = TRANS_IDX_MPS[st];
        }
        while self.range < 0x100 {
            self.range <<= 1;
            let b = self.next_bit();
            self.offset = (self.offset << 1) | b;
        }
        bin
    }

    fn decode_bypass(&mut self) -> u32 {
        let b = self.next_bit();
        self.offset = (self.offset << 1) | b;
        if self.offset >= self.range {
            self.offset -= self.range;
            1
        } else {
            0
        }
    }

    fn decode_terminate(&mut self) -> u32 {
        self.range -= 2;
        if self.offset >= self.range {
            1
        } else {
            while self.range < 0x100 {
                self.range <<= 1;
                let b = self.next_bit();
                self.offset = (self.offset << 1) | b;
            }
            0
        }
    }
}

// ---------------------------------------------------------------------
// neighbour helper
// ---------------------------------------------------------------------
fn nb<'d>(dec: &'d Decoder, mb_addr: usize, dx: i32, dy: i32) -> Option<&'d MbInfo> {
    let idx = dec.neighbour(mb_addr, dx, dy)?;
    let mi = &dec.pic.mbs[idx];
    if mi.present && mi.slice_id == dec.slice_id {
        Some(mi)
    } else {
        None
    }
}

fn decode_coeff_abs_level_minus1(
    eng: &mut CabacEngine,
    base: usize,
    gt1_cap: i32,
    n_eq1: &mut i32,
    n_gt1: &mut i32,
) -> i32 {
    let inc0 = if *n_gt1 > 0 { 0 } else { std::cmp::min(4, 1 + *n_eq1) };
    let b0 = eng.decode_bin(base + inc0 as usize);
    if b0 == 0 {
        *n_eq1 += 1;
        return 0;
    }
    let ctx_c = base + 5 + std::cmp::min(gt1_cap, *n_gt1) as usize;
    let mut val = 1i32;
    let mut i = 1;
    while i < 14 {
        if eng.decode_bin(ctx_c) == 0 {
            *n_gt1 += 1;
            return val;
        }
        val += 1;
        i += 1;
    }
    let mut k = 0i32;
    while eng.decode_bypass() == 1 {
        val += 1 << k;
        k += 1;
        if k > 20 {
            break;
        }
    }
    while k > 0 {
        k -= 1;
        val += (eng.decode_bypass() as i32) << k;
    }
    *n_gt1 += 1;
    val
}

struct ResidualResult {
    coded: bool,
    coeffs: Vec<i32>,
    total: u8,
}

/// One `residual_block_cabac` (§9.3.3.1.1.8/9). `cat` is the block
/// category (see the CBF_BASE table comment). `cbf_inc` is the
/// coded_block_flag context increment; `None` for cat 5 (8x8 blocks have
/// no coded_block_flag). Returned coefficients are indexed by scan
/// position.
fn residual_block(
    eng: &mut CabacEngine,
    cat: usize,
    cbf_inc: Option<usize>,
    max_num_coeff: usize,
) -> R<ResidualResult> {
    if let Some(inc) = cbf_inc {
        let cbf = eng.decode_bin(CBF_BASE[cat] + inc);
        if cbf == 0 {
            return Ok(ResidualResult { coded: false, coeffs: vec![0; max_num_coeff], total: 0 });
        }
    }
    let sig_base = SIG_BASE[cat];
    let last_base = LAST_BASE[cat];
    let abs_base = ABS_BASE[cat];
    let mut sig = vec![false; max_num_coeff];
    let mut last_pos = max_num_coeff - 1;
    let mut found_last = false;
    let num_positions = if max_num_coeff > 0 { max_num_coeff - 1 } else { 0 };
    let mut i = 0usize;
    while i < num_positions {
        let (inc, linc) = match cat {
            5 => (SIG_8X8[i] as usize, LAST_8X8[i] as usize),
            // Chroma DC: ctxInc = Min(i / NumCoeffC8x8-ish, 2); for 4:2:0
            // (max_num_coeff = 4) this is Min(i, 2).
            3 => {
                let v = std::cmp::min(i / std::cmp::max(1, max_num_coeff / 4), 2);
                (v, v)
            }
            _ => (i, i),
        };
        let s = eng.decode_bin(sig_base + inc);
        if s == 1 {
            sig[i] = true;
            let l = eng.decode_bin(last_base + linc);
            if l == 1 {
                last_pos = i;
                found_last = true;
                break;
            }
        }
        i += 1;
    }
    if !found_last {
        sig[max_num_coeff - 1] = true;
        last_pos = max_num_coeff - 1;
    }
    let positions: Vec<usize> = (0..=last_pos).filter(|&p| sig[p]).collect();
    let total = positions.len() as u8;
    let mut coeffs = vec![0i32; max_num_coeff];
    let mut n_eq1 = 0i32;
    let mut n_gt1 = 0i32;
    // coeff_abs_level_minus1 ctxInc cap: 3 for chroma DC, else 4.
    let gt1_cap = if cat == 3 { 3 } else { 4 };
    for &p in positions.iter().rev() {
        let lvl = decode_coeff_abs_level_minus1(eng, abs_base, gt1_cap, &mut n_eq1, &mut n_gt1);
        let sign = eng.decode_bypass();
        let val = lvl + 1;
        coeffs[p] = if sign == 1 { -val } else { val };
    }
    Ok(ResidualResult { coded: true, coeffs, total })
}

// ---------------------------------------------------------------------
// mb_type decoding (I-slice)
// ---------------------------------------------------------------------
enum MbTypeI {
    I4x4,
    Pcm,
    I16 { mode: i32, chroma_cbp: i32, luma_cbp: i32 },
}

fn decode_mb_type(dec: &Decoder, eng: &mut CabacEngine, mb_addr: usize) -> R<MbTypeI> {
    let a_inc = match nb(dec, mb_addr, -1, 0) {
        Some(m) if m.kind != MbKind::INxN => 1,
        _ => 0,
    };
    let b_inc = match nb(dec, mb_addr, 0, -1) {
        Some(m) if m.kind != MbKind::INxN => 1,
        _ => 0,
    };
    let inc = a_inc + b_inc;
    let bin0 = eng.decode_bin(CTX_MB_TYPE + inc);
    if bin0 == 0 {
        return Ok(MbTypeI::I4x4);
    }
    if eng.decode_terminate() == 1 {
        return Ok(MbTypeI::Pcm);
    }
    // Suffix bins (§9.3.3.1.1.1, I-slice mb_type, base ctxIdx 3): ctx 6 =
    // CodedBlockPatternLuma part, ctx 7/8 = CodedBlockPatternChroma part,
    // ctx 9/10 = Intra16x16PredMode (high bit first).
    let luma = eng.decode_bin(CTX_MB_TYPE + 3) as i32; // ctx 6
    let chroma_part: i32 = if eng.decode_bin(CTX_MB_TYPE + 4) == 0 {
        // ctx 7
        0
    } else if eng.decode_bin(CTX_MB_TYPE + 5) == 0 {
        // ctx 8
        1
    } else {
        2
    };
    let pred = ((eng.decode_bin(CTX_MB_TYPE + 6) as i32) << 1) // ctx 9
        | (eng.decode_bin(CTX_MB_TYPE + 7) as i32); // ctx 10
    let mb_type = 1 + pred + 4 * chroma_part + 12 * luma;
    let v = mb_type - 1;
    let mode = v % 4;
    let chroma_cbp = (v / 4) % 3;
    let luma_cbp = if v >= 12 { 15 } else { 0 };
    Ok(MbTypeI::I16 { mode, chroma_cbp, luma_cbp })
}

fn pred_intra4_mode(dec: &Decoder, mb_addr: usize, col: usize, row: usize, cur: &[i32; 16]) -> i32 {
    // §8.3.1.1: an available neighbour macroblock that is not I_NxN
    // contributes mode 2; only an unavailable neighbour forces the
    // fallback to 2 when the other side is missing too.
    let a = if col == 0 {
        match nb(dec, mb_addr, -1, 0) {
            None => -1,
            Some(m) => {
                if m.kind != MbKind::INxN {
                    2
                } else {
                    m.intra4_modes[row * 4 + 3] as i32
                }
            }
        }
    } else {
        cur[row * 4 + col - 1]
    };
    let b = if row == 0 {
        match nb(dec, mb_addr, 0, -1) {
            None => -1,
            Some(m) => {
                if m.kind != MbKind::INxN {
                    2
                } else {
                    m.intra4_modes[3 * 4 + col] as i32
                }
            }
        }
    } else {
        cur[(row - 1) * 4 + col]
    };
    if a < 0 || b < 0 { 2 } else { a.min(b) }
}

fn pred_intra8_mode(dec: &Decoder, mb_addr: usize, blk: usize, cur4: &[i32; 16]) -> i32 {
    // §8.3.1.1/8.3.1.2: the most probable mode for an 8x8 block is derived
    // at 4x4 granularity from the modes of the 4x4 blocks adjacent to the
    // 8x8 block's top-left corner (the current MB's intra4_modes array
    // carries the 8x8 modes replicated over their sub-blocks).
    let bx = (blk % 2) * 2;
    let by = (blk / 2) * 2;
    let a = if bx == 0 {
        match nb(dec, mb_addr, -1, 0) {
            None => -1,
            Some(m) => {
                if m.kind != MbKind::INxN {
                    2
                } else {
                    m.intra4_modes[by * 4 + 3] as i32
                }
            }
        }
    } else {
        cur4[by * 4 + bx - 1]
    };
    let b = if by == 0 {
        match nb(dec, mb_addr, 0, -1) {
            None => -1,
            Some(m) => {
                if m.kind != MbKind::INxN {
                    2
                } else {
                    m.intra4_modes[3 * 4 + bx] as i32
                }
            }
        }
    } else {
        cur4[(by - 1) * 4 + bx]
    };
    if a < 0 || b < 0 { 2 } else { a.min(b) }
}

fn decode_rem_mode(eng: &mut CabacEngine) -> i32 {
    // rem_intra_pred_mode: three regular bins, all at ctxIdx 69, LSB first.
    let b0 = eng.decode_bin(CTX_PREV_INTRA + 1);
    let b1 = eng.decode_bin(CTX_PREV_INTRA + 1);
    let b2 = eng.decode_bin(CTX_PREV_INTRA + 1);
    (b0 | (b1 << 1) | (b2 << 2)) as i32
}

fn neighbour_chroma_cbp(m: Option<&MbInfo>) -> Option<i32> {
    m.map(|mi| ((mi.cbp >> 4) & 3) as i32)
}

// ---------------------------------------------------------------------
// Main entry point
// ---------------------------------------------------------------------
pub fn decode_mb_cabac<'a>(
    dec: &mut Decoder,
    eng: &mut CabacEngine<'a>,
    mb_addr: usize,
) -> R<(MbCoeffs, Option<(&'a [u8], usize)>)> {
    if eng.pending_terminate {
        let _ = eng.decode_terminate();
        eng.pending_terminate = false;
    }

    let mut coeffs = MbCoeffs::default();

    let mbt = decode_mb_type(dec, eng, mb_addr)?;

    if let MbTypeI::Pcm = mbt {
        // align to byte boundary
        let pcm_start = (eng.bit_pos + 7) / 8;
        let data = eng.data;
        if pcm_start + 384 > data.len() {
            return Err(corrupt("invalid_bitstream", "truncated PCM data"));
        }
        let (mx, my) = dec.mb_xy(mb_addr);
        let x0 = (mx as usize) * 16;
        let y0 = (my as usize) * 16;
        let lw = dec.pic.luma_w;
        let cw = dec.pic.luma_w / 2;
        let mut p = pcm_start;
        for yy in 0..16 {
            for xx in 0..16 {
                dec.pic.luma[(y0 + yy) * lw + (x0 + xx)] = data[p];
                p += 1;
            }
        }
        let cx0 = (mx as usize) * 8;
        let cy0 = (my as usize) * 8;
        for yy in 0..8 {
            for xx in 0..8 {
                dec.pic.cb[(cy0 + yy) * cw + (cx0 + xx)] = data[p];
                p += 1;
            }
        }
        for yy in 0..8 {
            for xx in 0..8 {
                dec.pic.cr[(cy0 + yy) * cw + (cx0 + xx)] = data[p];
                p += 1;
            }
        }
        let idx = mb_addr;
        {
            let mi = &mut dec.pic.mbs[idx];
            mi.present = true;
            mi.slice_id = dec.slice_id;
            mi.kind = MbKind::IPcm;
            mi.qp = dec.slice_qp;
            mi.qp_cb = dec.slice_qp;
            mi.qp_cr = dec.slice_qp;
            mi.cbp = 0x0F | (2 << 4);
            mi.tc_luma = [16; 16];
            mi.tc_luma_dc = 0;
            mi.tc_chroma = [16; 8];
            mi.tc_chroma_dc = [0; 2];
            mi.coded_luma = [true; 16];
            mi.coded_luma8 = [true; 4];
            mi.coded_chroma = [true; 8];
            mi.coded_chroma_dc = [true; 2];
            mi.use_8x8 = false;
            mi.intra16_mode = 0;
            mi.chroma_mode = 0;
        }
        dec.prev_mb_qp_delta_nonzero = false;
        return Ok((coeffs, Some((data, pcm_start + 384))));
    }

    let is_i16 = matches!(mbt, MbTypeI::I16 { .. });

    let mut use_8x8 = false;
    if !is_i16 && dec.pps.transform_8x8_mode_flag {
        let a = match nb(dec, mb_addr, -1, 0) { Some(m) => m.use_8x8 as i32, None => 0 };
        let b = match nb(dec, mb_addr, 0, -1) { Some(m) => m.use_8x8 as i32, None => 0 };
        let bit = eng.decode_bin(CTX_TRANSFORM8X8 + (a + b) as usize);
        use_8x8 = bit == 1;
    }

    let mut intra4_modes = [2i32; 16];
    let mut intra8_modes = [2i32; 4];
    let mut intra16_mode = 0i32;

    if !is_i16 {
        if use_8x8 {
            for blk in 0..4 {
                let predicted = pred_intra8_mode(dec, mb_addr, blk, &intra4_modes);
                let flag = eng.decode_bin(CTX_PREV_INTRA);
                let mode = if flag == 1 {
                    predicted
                } else {
                    let rem = decode_rem_mode(eng);
                    if rem < predicted { rem } else { rem + 1 }
                };
                intra8_modes[blk] = mode;
                // propagate to the 4 sub 4x4 blocks for neighbour prediction purposes
                let row = blk / 2;
                let col = blk % 2;
                for dy in 0..2 {
                    for dx in 0..2 {
                        intra4_modes[(row * 2 + dy) * 4 + (col * 2 + dx)] = mode;
                    }
                }
            }
        } else {
            for blk in 0..16 {
                let (bx, by) = crate::h264::luma4_pos(blk);
                let predicted = pred_intra4_mode(dec, mb_addr, bx, by, &intra4_modes);
                let flag = eng.decode_bin(CTX_PREV_INTRA);
                let mode = if flag == 1 {
                    predicted
                } else {
                    let rem = decode_rem_mode(eng);
                    if rem < predicted { rem } else { rem + 1 }
                };
                intra4_modes[by * 4 + bx] = mode;
            }
        }
    } else if let MbTypeI::I16 { mode, .. } = mbt {
        intra16_mode = mode;
    }

    // intra_chroma_pred_mode
    let a_cm = match nb(dec, mb_addr, -1, 0) { Some(m) => (m.chroma_mode != 0) as i32, None => 0 };
    let b_cm = match nb(dec, mb_addr, 0, -1) { Some(m) => (m.chroma_mode != 0) as i32, None => 0 };
    let bin0 = eng.decode_bin(CTX_CHROMA_MODE0 + (a_cm + b_cm) as usize);
    let chroma_mode = if bin0 == 0 {
        0
    } else {
        let b1 = eng.decode_bin(CTX_CHROMA_MODE_CONT);
        if b1 == 0 {
            1
        } else {
            let b2 = eng.decode_bin(CTX_CHROMA_MODE_CONT);
            if b2 == 0 { 2 } else { 3 }
        }
    };

    // coded_block_pattern
    let (luma_cbp, chroma_cbp) = if let MbTypeI::I16 { chroma_cbp, luma_cbp, .. } = mbt {
        (luma_cbp, chroma_cbp)
    } else {
        // §9.3.3.1.1.7: for each 8x8 quadrant, condTerm is 1 when the
        // neighbouring 8x8 block (the adjacent quadrant of the left/top
        // neighbour macroblock, or this macroblock's own already-decoded
        // quadrant for the right/bottom quadrants) has cbp bit 0; an
        // unavailable neighbour contributes 0.
        let mut cbp_bits = 0i32;
        for q in 0..4usize {
            let a_term = if q % 2 == 1 {
                ((cbp_bits >> (q - 1)) & 1) == 0
            } else {
                match nb(dec, mb_addr, -1, 0) {
                    Some(m) => ((m.cbp >> ((q / 2) * 2 + 1)) & 1) == 0,
                    None => false,
                }
            };
            let b_term = if q >= 2 {
                ((cbp_bits >> (q - 2)) & 1) == 0
            } else {
                match nb(dec, mb_addr, 0, -1) {
                    Some(m) => ((m.cbp >> (2 + (q % 2))) & 1) == 0,
                    None => false,
                }
            };
            let inc = (a_term as usize) + 2 * (b_term as usize);
            let bit = eng.decode_bin(CTX_CBP_LUMA + inc);
            cbp_bits |= (bit as i32) << q;
        }
        // Chroma part: neighbour value is its CodedBlockPatternChroma,
        // with an unavailable neighbour treated as 0.
        let ca = neighbour_chroma_cbp(nb(dec, mb_addr, -1, 0)).unwrap_or(0);
        let cb = neighbour_chroma_cbp(nb(dec, mb_addr, 0, -1)).unwrap_or(0);
        let inc0 = ((ca > 0) as usize) + 2 * ((cb > 0) as usize);
        let bin0 = eng.decode_bin(CTX_CBP_CHROMA0 + inc0);
        let chroma = if bin0 == 0 {
            0
        } else {
            let inc1 = ((ca == 2) as usize) + 2 * ((cb == 2) as usize);
            let bin1 = eng.decode_bin(CTX_CBP_CHROMA1 + inc1);
            1 + (bin1 as i32)
        };
        (cbp_bits, chroma)
    };
    let cbp: i32 = luma_cbp | (chroma_cbp << 4);

    // mb_qp_delta
    let mut qp = if mb_addr > 0
        && dec.pic.mbs[mb_addr - 1].present
        && dec.pic.mbs[mb_addr - 1].slice_id == dec.slice_id
    {
        dec.pic.mbs[mb_addr - 1].qp
    } else {
        dec.slice_qp
    };
    let needs_qp_delta = cbp != 0 || is_i16;
    let mut delta = 0i32;
    if needs_qp_delta {
        let ctx0 = CTX_QP_DELTA0 + if dec.prev_mb_qp_delta_nonzero { 1 } else { 0 };
        let mut code_num = 0i32;
        if eng.decode_bin(ctx0) == 1 {
            code_num = 1;
            if eng.decode_bin(CTX_QP_DELTA1) == 1 {
                code_num = 2;
                loop {
                    if eng.decode_bin(CTX_QP_DELTA2) == 0 {
                        break;
                    }
                    code_num += 1;
                    if code_num > 100 {
                        return Err(corrupt("invalid_bitstream", "mb_qp_delta overflow"));
                    }
                }
            }
        }
        delta = if code_num % 2 == 0 { -(code_num / 2) } else { (code_num + 1) / 2 };
    }
    dec.prev_mb_qp_delta_nonzero = delta != 0;
    qp = ((qp + delta) % 52 + 52) % 52;
    let qp_bd = qp;
    let qp_cb = clip3(-6, 51, qp_bd + dec.pps.chroma_qp_index_offset);
    let qp_cr = qp_cb;

    // ---------------- residual decoding ----------------
    let mut tc_luma = [0u8; 16];
    let mut tc_luma_dc = 0u8;
    let mut tc_chroma = [0u8; 8];
    let mut tc_chroma_dc = [0u8; 2];
    let mut coded_luma = [false; 16];
    let mut coded_luma8 = [false; 4];
    let mut coded_chroma = [false; 8];
    let mut coded_chroma_dc = [false; 2];
    let mut luma_dc_flag = false;

    // neighbour coded flags accessor (same-category)
    let nb_coded_luma = |dec: &Decoder, addr: usize, dx: i32, dy: i32, blk_sel: usize| -> Option<bool> {
        nb(dec, addr, dx, dy).map(|m| m.coded_luma[blk_sel])
    };
    let _ = nb_coded_luma; // kept for clarity; simplistic neighbour inc below

    if is_i16 {
        let a_dc = match nb(dec, mb_addr, -1, 0) { Some(m) => (m.tc_luma_dc > 0) as i32, None => 1 };
        let b_dc = match nb(dec, mb_addr, 0, -1) { Some(m) => (m.tc_luma_dc > 0) as i32, None => 1 };
        let res = residual_block(eng, 0, Some((a_dc + 2 * b_dc) as usize), 16)?;
        luma_dc_flag = res.coded;
        tc_luma_dc = res.total;
        for i in 0..16 {
            coeffs.luma_dc[i] = res.coeffs[i];
        }
        coeffs.has_luma_dc = res.coded;
    }

    for q in 0..4 {
        if (luma_cbp & (1 << q)) == 0 {
            continue;
        }
        if use_8x8 {
            // 8x8 blocks have no coded_block_flag in CABAC (§9.3.3.1.1.8):
            // the significant map is decoded unconditionally.
            let res = residual_block(eng, 5, None, 64)?;
            coded_luma8[q] = res.coded;
            if res.coded {
                for i in 0..64 {
                    let raster = ZIGZAG_8X8[i] as usize;
                    coeffs.luma8[q][raster] = res.coeffs[i];
                }
            }
            // mark constituent 4x4 flags for neighbour propagation purposes
            let row = q / 2;
            let col = q % 2;
            for dy in 0..2 {
                for dx in 0..2 {
                    let b = (row * 2 + dy) * 4 + (col * 2 + dx);
                    coded_luma[b] = res.coded;
                    tc_luma[b] = res.total;
                }
            }
        } else {
            let row0 = (q / 2) * 2;
            let col0 = (q % 2) * 2;
            for dy in 0..2 {
                for dx in 0..2 {
                    let blk = (row0 + dy) * 4 + (col0 + dx);
                    let a_cf = if (col0 + dx) == 0 {
                        match nb(dec, mb_addr, -1, 0) {
                            Some(m) => m.coded_luma[(row0 + dy) * 4 + 3] as i32,
                            None => 1,
                        }
                    } else {
                        coded_luma[blk - 1] as i32
                    };
                    let b_cf = if (row0 + dy) == 0 {
                        match nb(dec, mb_addr, 0, -1) {
                            Some(m) => m.coded_luma[3 * 4 + (col0 + dx)] as i32,
                            None => 1,
                        }
                    } else {
                        coded_luma[blk - 4] as i32
                    };
                    let cat = if is_i16 { 1 } else { 2 };
                    let max_nc = if is_i16 { 15 } else { 16 };
                    let scan_off = if is_i16 { 1 } else { 0 };
                    let res = residual_block(eng, cat, Some((a_cf + 2 * b_cf) as usize), max_nc)?;
                    coded_luma[blk] = res.coded;
                    tc_luma[blk] = res.total;
                    if res.coded {
                        // MbCoeffs stores 4x4 levels in scan order (the
                        // dequantiser maps through the zigzag itself), so
                        // keep scan positions; I_16x16 AC blocks start at
                        // scan position 1.
                        for i in 0..max_nc {
                            coeffs.luma[blk][i + scan_off] = res.coeffs[i];
                        }
                    }
                }
            }
        }
    }

    if chroma_cbp >= 1 {
        for c in 0..2 {
            let a_cf = match nb(dec, mb_addr, -1, 0) { Some(m) => m.coded_chroma_dc[c] as i32, None => 1 };
            let b_cf = match nb(dec, mb_addr, 0, -1) { Some(m) => m.coded_chroma_dc[c] as i32, None => 1 };
            let res = residual_block(eng, 3, Some((a_cf + 2 * b_cf) as usize), 4)?;
            coded_chroma_dc[c] = res.coded;
            tc_chroma_dc[c] = res.total;
            if res.coded {
                for i in 0..4 {
                    coeffs.chroma_dc[c][i] = res.coeffs[i];
                }
            }
        }
    }
    if chroma_cbp >= 2 {
        for c in 0..2 {
            for blk4 in 0..4 {
                let idx = c * 4 + blk4;
                let bx = blk4 % 2;
                let by = blk4 / 2;
                // coded_block_flag neighbour terms use the adjacent 4x4
                // chroma block: this MB's own left/top block when inside,
                // otherwise the facing block of the neighbour MB.
                let a_cf = if bx == 0 {
                    match nb(dec, mb_addr, -1, 0) {
                        Some(m) => m.coded_chroma[c * 4 + by * 2 + 1] as i32,
                        None => 1,
                    }
                } else {
                    coded_chroma[idx - 1] as i32
                };
                let b_cf = if by == 0 {
                    match nb(dec, mb_addr, 0, -1) {
                        Some(m) => m.coded_chroma[c * 4 + 2 + bx] as i32,
                        None => 1,
                    }
                } else {
                    coded_chroma[idx - 2] as i32
                };
                let res = residual_block(eng, 4, Some((a_cf + 2 * b_cf) as usize), 15)?;
                coded_chroma[idx] = res.coded;
                tc_chroma[idx] = res.total;
                if res.coded {
                    // Scan order, starting at scan position 1 (AC block).
                    for i in 0..15 {
                        coeffs.chroma[idx][i + 1] = res.coeffs[i];
                    }
                }
            }
        }
    }

    // fill MbInfo
    {
        let idx = mb_addr;
        let mi = &mut dec.pic.mbs[idx];
        mi.present = true;
        mi.slice_id = dec.slice_id;
        mi.kind = if is_i16 { MbKind::I16 } else { MbKind::INxN };
        mi.qp = qp_bd;
        mi.qp_cb = qp_cb;
        mi.qp_cr = qp_cr;
        mi.cbp = cbp as u32;
        mi.use_8x8 = use_8x8;
        mi.intra4_modes = {
            let mut a = [0u8; 16];
            for i in 0..16 { a[i] = intra4_modes[i] as u8; }
            a
        };
        mi.intra8_modes = {
            let mut a = [0u8; 4];
            for i in 0..4 { a[i] = intra8_modes[i] as u8; }
            a
        };
        mi.intra16_mode = intra16_mode as u8;
        mi.chroma_mode = chroma_mode as u8;
        mi.tc_luma = tc_luma;
        mi.tc_luma_dc = tc_luma_dc;
        mi.tc_chroma = tc_chroma;
        mi.tc_chroma_dc = tc_chroma_dc;
        mi.coded_luma = coded_luma;
        mi.coded_luma8 = coded_luma8;
        mi.coded_chroma = coded_chroma;
        mi.coded_chroma_dc = coded_chroma_dc;
        let _ = luma_dc_flag;
    }

    let _ = eng.decode_terminate();

    Ok((coeffs, None))
}
