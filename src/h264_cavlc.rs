//! CAVLC entropy decoder for H.264 I, P and B slices (8-bit 4:2:0,
//! frames only). Implements macroblock_layer(), mb_pred(), sub_mb_pred()
//! and residual() parsing per ITU-T H.264 §7.3.5 and §9.2 for I_NxN,
//! I_16x16, I_PCM and inter macroblocks. Skipped macroblocks carry no
//! syntax and are handled by the slice loop.

use crate::h264::inter::{self, InterMb, PredSyntax};
use crate::h264::pred::MbCoeffs;
use crate::h264::tables;
use crate::h264::{BitReader, Decoder, MbInfo, MbKind, SliceKind};
use crate::{corrupt, R};

/// Table 9-4b-ish mapping: golomb code number -> intra4x4/intra8x8 CBP code.
/// Low 4 bits = luma 8x8-quadrant coded flags, bits 4..5 = chroma CBP.
const INTRA_CBP_TABLE: [u8; 48] = [
    47, 31, 15, 0, 23, 27, 29, 30, 7, 11, 13, 14, 39, 43, 45, 46, 16, 3, 5, 10, 12, 19, 21, 26,
    28, 35, 37, 42, 44, 1, 2, 4, 8, 17, 18, 20, 24, 6, 9, 22, 25, 32, 33, 34, 36, 40, 38, 41,
];

/// Table 9-4, inter column (ChromaArrayType 1): golomb code number ->
/// coded_block_pattern of an inter macroblock, same layout as above.
const INTER_CBP_TABLE: [u8; 48] = [
    0, 16, 1, 2, 4, 8, 32, 3, 5, 10, 12, 15, 47, 7, 11, 13, 14, 6, 9, 31, 35, 37, 42, 44, 33, 34,
    36, 40, 39, 43, 45, 46, 17, 18, 20, 24, 19, 21, 26, 28, 23, 27, 29, 30, 22, 25, 38, 41,
];

enum NcKind {
    Normal(i32),
    ChromaDc,
}

pub fn decode_mb_cavlc(dec: &mut Decoder, br: &mut BitReader, mb_addr: usize) -> R<MbCoeffs> {
    let mb_type = br.ue()?;

    // Determine running QP from previous MB in same slice.
    let qp_prev: i32 = if mb_addr > 0 {
        let prev = &dec.pic.mbs[mb_addr - 1];
        if prev.present && prev.slice_id == dec.slice_id {
            prev.qp as i32
        } else {
            dec.slice_qp as i32
        }
    } else {
        dec.slice_qp as i32
    };

    // Tables 7-13 / 7-14: in P and B slices the intra macroblock types
    // follow the inter ones, offset by 5 and 23.
    let intra_type = match dec.slice_kind {
        SliceKind::I => mb_type,
        SliceKind::P => {
            if mb_type < 5 {
                return decode_inter(dec, br, mb_addr, qp_prev, mb_type);
            }
            mb_type - 5
        }
        SliceKind::B => {
            if mb_type < 23 {
                return decode_inter(dec, br, mb_addr, qp_prev, mb_type);
            }
            mb_type - 23
        }
    };

    if intra_type == 25 {
        return decode_ipcm(dec, br, mb_addr, qp_prev);
    } else if intra_type == 0 {
        return decode_inxn(dec, br, mb_addr, qp_prev);
    } else if (1..=24).contains(&intra_type) {
        return decode_i16(dec, br, mb_addr, qp_prev, intra_type);
    }
    Err(corrupt("invalid_bitstream", "invalid mb_type"))
}

fn decode_ipcm(dec: &mut Decoder, br: &mut BitReader, mb_addr: usize, qp_prev: i32) -> R<MbCoeffs> {
    br.align_to_byte();
    let wmb = dec.pic.width_mbs as usize;
    let mb_x = mb_addr % wmb;
    let mb_y = mb_addr / wmb;
    let lw = dec.pic.luma_w;
    for row in 0..16 {
        for col in 0..16 {
            let v = br.byte()?;
            let idx = (mb_y * 16 + row) * lw + mb_x * 16 + col;
            dec.pic.luma[idx] = v;
        }
    }
    let cw = dec.pic.luma_w / 2;
    for row in 0..8 {
        for col in 0..8 {
            let v = br.byte()?;
            let idx = (mb_y * 8 + row) * cw + mb_x * 8 + col;
            dec.pic.cb[idx] = v;
        }
    }
    for row in 0..8 {
        for col in 0..8 {
            let v = br.byte()?;
            let idx = (mb_y * 8 + row) * cw + mb_x * 8 + col;
            dec.pic.cr[idx] = v;
        }
    }

    {
        let m = &mut dec.pic.mbs[mb_addr];
        m.present = true;
        m.slice_id = dec.slice_id;
        m.kind = MbKind::IPcm;
        m.qp = qp_prev;
        m.qp_cb = 0;
        m.qp_cr = 0;
        m.cbp = 0b1111 | (2 << 4);
        m.use_8x8 = false;
        m.intra4_modes = [0; 16];
        m.intra8_modes = [0; 4];
        m.intra16_mode = 0;
        m.chroma_mode = 0;
        // A neighbouring I_PCM macroblock counts as 16 coefficients in
        // every 4x4 block for the nC derivation (9.2.1).
        m.tc_luma = [16; 16];
        m.tc_luma_dc = 16;
        m.tc_chroma = [16; 8];
        m.tc_chroma_dc = [4; 2];
        m.coded_luma = [true; 16];
        m.coded_luma8 = [true; 4];
        m.coded_chroma = [true; 8];
        m.coded_chroma_dc = [true; 2];
    }
    dec.prev_mb_qp_delta_nonzero = false;
    Ok(MbCoeffs::default())
}

fn mb_avail(dec: &Decoder, idx: usize) -> bool {
    let m = &dec.pic.mbs[idx];
    m.present && m.slice_id == dec.slice_id
}

fn calc_nc(a: Option<u8>, b: Option<u8>) -> i32 {
    match (a, b) {
        (Some(x), Some(y)) => ((x as i32) + (y as i32) + 1) >> 1,
        (Some(x), None) => x as i32,
        (None, Some(y)) => y as i32,
        (None, None) => 0,
    }
}

fn left_tc_luma(dec: &Decoder, mb_addr: usize, by: usize) -> Option<u8> {
    dec.neighbour(mb_addr, -1, 0)
        .filter(|&i| mb_avail(dec, i))
        .map(|i| dec.pic.mbs[i].tc_luma[by * 4 + 3])
}
fn top_tc_luma(dec: &Decoder, mb_addr: usize, bx: usize) -> Option<u8> {
    dec.neighbour(mb_addr, 0, -1)
        .filter(|&i| mb_avail(dec, i))
        .map(|i| dec.pic.mbs[i].tc_luma[12 + bx])
}
fn nc_luma4(dec: &Decoder, mb_addr: usize, bx: usize, by: usize, local: &[u8; 16]) -> i32 {
    let a = if bx > 0 {
        Some(local[by * 4 + bx - 1])
    } else {
        left_tc_luma(dec, mb_addr, by)
    };
    let b = if by > 0 {
        Some(local[(by - 1) * 4 + bx])
    } else {
        top_tc_luma(dec, mb_addr, bx)
    };
    calc_nc(a, b)
}
fn nc_luma_dc(dec: &Decoder, mb_addr: usize) -> i32 {
    // Section 9.2.1: the I_16x16 luma DC block takes its nC from the
    // neighbouring 4x4 blocks A = (-1, 0) and B = (0, -1) relative to the
    // macroblock's top-left 4x4 block, i.e. the left MB's block (3, 0)
    // and the top MB's block (0, 3) TotalCoeff values.
    let a = left_tc_luma(dec, mb_addr, 0);
    let b = top_tc_luma(dec, mb_addr, 0);
    calc_nc(a, b)
}
fn nc_chroma_ac(dec: &Decoder, mb_addr: usize, c: usize, bx: usize, by: usize, local: &[u8; 8]) -> i32 {
    let base = c * 4;
    let a = if bx > 0 {
        Some(local[base + by * 2 + bx - 1])
    } else {
        dec.neighbour(mb_addr, -1, 0)
            .filter(|&i| mb_avail(dec, i))
            .map(|i| dec.pic.mbs[i].tc_chroma[base + by * 2 + 1])
    };
    let b = if by > 0 {
        Some(local[base + (by - 1) * 2 + bx])
    } else {
        dec.neighbour(mb_addr, 0, -1)
            .filter(|&i| mb_avail(dec, i))
            .map(|i| dec.pic.mbs[i].tc_chroma[base + 2 + bx])
    };
    calc_nc(a, b)
}

/// Sections 8.3.1.1 / 8.3.2.1: the contribution of an available
/// neighbouring macroblock that is not coded Intra_4x4 / Intra_8x8 to the
/// most-probable-mode derivation. It counts as mode 2 (e.g. an I_16x16
/// macroblock), except that an inter macroblock under
/// constrained_intra_pred_flag makes the predicted mode DC outright, the
/// same as an unavailable neighbour.
fn other_kind_mode(dec: &Decoder, m: &MbInfo) -> Option<i32> {
    if matches!(m.kind, MbKind::Inter) && dec.pps.constrained_intra_pred_flag {
        None
    } else {
        Some(2)
    }
}

fn left_mode4(dec: &Decoder, mb_addr: usize, bx: usize, by: usize, cur: &[u8; 16]) -> Option<i32> {
    if bx > 0 {
        return Some(cur[by * 4 + bx - 1] as i32);
    }
    let idx = dec.neighbour(mb_addr, -1, 0)?;
    if !mb_avail(dec, idx) {
        return None;
    }
    let m = &dec.pic.mbs[idx];
    if matches!(m.kind, MbKind::INxN) {
        Some(m.intra4_modes[by * 4 + 3] as i32)
    } else {
        other_kind_mode(dec, m)
    }
}
fn top_mode4(dec: &Decoder, mb_addr: usize, bx: usize, by: usize, cur: &[u8; 16]) -> Option<i32> {
    if by > 0 {
        return Some(cur[(by - 1) * 4 + bx] as i32);
    }
    let idx = dec.neighbour(mb_addr, 0, -1)?;
    if !mb_avail(dec, idx) {
        return None;
    }
    let m = &dec.pic.mbs[idx];
    if matches!(m.kind, MbKind::INxN) {
        Some(m.intra4_modes[12 + bx] as i32)
    } else {
        other_kind_mode(dec, m)
    }
}
fn left_mode8(dec: &Decoder, mb_addr: usize, qx: usize, qy: usize, cur: &[u8; 4]) -> Option<i32> {
    if qx > 0 {
        return Some(cur[qy * 2 + qx - 1] as i32);
    }
    let idx = dec.neighbour(mb_addr, -1, 0)?;
    if !mb_avail(dec, idx) {
        return None;
    }
    let m = &dec.pic.mbs[idx];
    if !matches!(m.kind, MbKind::INxN) {
        other_kind_mode(dec, m)
    } else if m.use_8x8 {
        Some(m.intra8_modes[qy * 2 + 1] as i32)
    } else {
        // The 4x4 block adjacent to the 8x8 block's top-left corner.
        Some(m.intra4_modes[(qy * 2) * 4 + 3] as i32)
    }
}
fn top_mode8(dec: &Decoder, mb_addr: usize, qx: usize, qy: usize, cur: &[u8; 4]) -> Option<i32> {
    if qy > 0 {
        return Some(cur[(qy - 1) * 2 + qx] as i32);
    }
    let idx = dec.neighbour(mb_addr, 0, -1)?;
    if !mb_avail(dec, idx) {
        return None;
    }
    let m = &dec.pic.mbs[idx];
    if !matches!(m.kind, MbKind::INxN) {
        other_kind_mode(dec, m)
    } else if m.use_8x8 {
        Some(m.intra8_modes[2 + qx] as i32)
    } else {
        // The 4x4 block adjacent to the 8x8 block's top-left corner.
        Some(m.intra4_modes[12 + qx * 2] as i32)
    }
}

fn match_coeff_token(br: &mut BitReader, table: &'static [(u32, u8, u8, u8)]) -> R<(u8, u8)> {
    let mut code = 0u32;
    let mut len = 0u8;
    loop {
        if len >= 32 {
            return Err(corrupt("invalid_bitstream", "coeff_token vlc not found"));
        }
        code = (code << 1) | br.bit()?;
        len += 1;
        for &(cb, cl, tc, t1) in table {
            if cl == len && cb == code {
                return Ok((tc, t1));
            }
        }
    }
}

fn match_vlc(br: &mut BitReader, table: &'static [(u32, u8)]) -> R<u32> {
    let mut code = 0u32;
    let mut len = 0u8;
    loop {
        if len >= 32 {
            return Err(corrupt("invalid_bitstream", "vlc not found"));
        }
        code = (code << 1) | br.bit()?;
        len += 1;
        for (idx, &(cb, cl)) in table.iter().enumerate() {
            if cl == len && cb == code {
                return Ok(idx as u32);
            }
        }
    }
}

/// Two-level lookup for one VLC table: the next 8 bits select either a
/// code of up to 8 bits or a second table indexed by the 8 bits after
/// them. An entry holds the code length in bits 8..12 and the index of
/// the code in its source table in bits 0..7; 0 means "no code here".
struct Vlc {
    first: [u16; 256],
    second: Vec<[u16; 256]>,
}

const VLC_SECOND: u16 = 0x8000;

impl Vlc {
    fn build(codes: impl Iterator<Item = (u32, u8)>) -> Vlc {
        let mut v = Vlc { first: [0; 256], second: Vec::new() };
        for (idx, (code, len)) in codes.enumerate() {
            let entry = ((len as u16) << 8) | idx as u16;
            if len == 0 || len > 16 || idx > 255 {
                // Not representable: such a code is left to the
                // bit-by-bit search.
                continue;
            }
            if len <= 8 {
                let base = (code << (8 - len)) as usize;
                for slot in &mut v.first[base..base + (1usize << (8 - len))] {
                    if *slot == 0 {
                        *slot = entry;
                    }
                }
            } else {
                let rest = len - 8;
                let prefix = (code >> rest) as usize;
                let t = if v.first[prefix] & VLC_SECOND != 0 {
                    (v.first[prefix] & 0xff) as usize
                } else if v.first[prefix] == 0 && v.second.len() < 256 {
                    v.second.push([0; 256]);
                    v.first[prefix] = VLC_SECOND | (v.second.len() - 1) as u16;
                    v.second.len() - 1
                } else {
                    continue;
                };
                let base = ((code & ((1u32 << rest) - 1)) << (8 - rest)) as usize;
                for slot in &mut v.second[t][base..base + (1usize << (8 - rest))] {
                    if *slot == 0 {
                        *slot = entry;
                    }
                }
            }
        }
        v
    }

    /// Index of the code at the reader's position, consuming it. `None`
    /// when the table has no entry for these bits or the code would run
    /// past the end of the data; the reader is then left untouched.
    #[inline]
    fn read(&self, br: &mut BitReader) -> Option<usize> {
        let w = br.peek32();
        let mut e = self.first[(w >> 24) as usize];
        if e & VLC_SECOND != 0 {
            e = self.second[(e & 0xff) as usize][((w >> 16) & 0xff) as usize];
        }
        let len = (e >> 8) as usize;
        if len == 0 || len > br.bits_remaining() {
            return None;
        }
        br.skip(len as u32);
        Some((e & 0xff) as usize)
    }
}

struct VlcTables {
    coeff_token: [Vlc; 5],
    total_zeros: Vec<Vlc>,
    total_zeros_chroma_dc: Vec<Vlc>,
    run_before: Vec<Vlc>,
}

const COEFF_TOKEN_TABLES: [&[(u32, u8, u8, u8)]; 5] = [
    tables::COEFF_TOKEN_NC_0_1,
    tables::COEFF_TOKEN_NC_2_3,
    tables::COEFF_TOKEN_NC_4_7,
    tables::COEFF_TOKEN_NC_8P,
    tables::COEFF_TOKEN_CHROMA_DC,
];

fn vlc_tables() -> &'static VlcTables {
    static TABLES: std::sync::OnceLock<VlcTables> = std::sync::OnceLock::new();
    TABLES.get_or_init(|| {
        let plain = |t: &[&[(u32, u8)]]| -> Vec<Vlc> { t.iter().map(|c| Vlc::build(c.iter().copied())).collect() };
        VlcTables {
            coeff_token: COEFF_TOKEN_TABLES.map(|t| Vlc::build(t.iter().map(|&(c, l, _, _)| (c, l)))),
            total_zeros: plain(tables::TOTAL_ZEROS),
            total_zeros_chroma_dc: plain(tables::TOTAL_ZEROS_CHROMA_DC),
            run_before: plain(tables::RUN_BEFORE),
        }
    })
}

/// coeff_token through the lookup table `which` (an index into
/// COEFF_TOKEN_TABLES); bits the lookup cannot resolve go to the
/// bit-by-bit search, which also reports the errors.
#[inline]
fn read_coeff_token(br: &mut BitReader, vt: &VlcTables, which: usize) -> R<(u8, u8)> {
    let table = COEFF_TOKEN_TABLES[which];
    match vt.coeff_token[which].read(br) {
        Some(i) => Ok((table[i].2, table[i].3)),
        None => match_coeff_token(br, table),
    }
}

#[inline]
fn read_vlc(br: &mut BitReader, fast: &Vlc, table: &'static [(u32, u8)]) -> R<u32> {
    match fast.read(br) {
        Some(i) => Ok(i as u32),
        None => match_vlc(br, table),
    }
}

fn residual_block(br: &mut BitReader, max_num_coeff: usize, nc: NcKind) -> R<([i32; 16], u8)> {
    let vt = vlc_tables();
    let which = match nc {
        NcKind::ChromaDc => 4,
        NcKind::Normal(n) => {
            if n < 2 {
                0
            } else if n < 4 {
                1
            } else if n < 8 {
                2
            } else {
                3
            }
        }
    };

    let (total_coeffs, trailing_ones) = read_coeff_token(br, vt, which)?;
    let mut levels = [0i32; 16];
    if total_coeffs == 0 {
        return Ok((levels, 0));
    }
    let tc = total_coeffs as usize;
    let t1 = trailing_ones as usize;

    let mut level_decode = [0i32; 16];
    for i in 0..t1 {
        let s = br.bit()?;
        level_decode[i] = if s == 0 { 1 } else { -1 };
    }

    let mut suffix_length: u32 = if tc > 10 && t1 < 3 { 1 } else { 0 };

    for i in t1..tc {
        let mut prefix: u32 = 0;
        let lz = br.peek32().leading_zeros();
        if lz < 32 && (lz + 1) as usize <= br.bits_remaining() {
            // The whole prefix (zeros and the closing 1) is in view.
            prefix = lz;
            br.skip(lz + 1);
        } else {
            loop {
                let b = br.bit()?;
                if b == 1 {
                    break;
                }
                prefix += 1;
                if prefix > 63 {
                    return Err(corrupt("invalid_bitstream", "level_prefix overflow"));
                }
            }
        }

        let suffix_size: u32 = if prefix == 14 && suffix_length == 0 {
            4
        } else if prefix >= 15 {
            prefix - 3
        } else {
            suffix_length
        };

        let suffix: i32 = if suffix_size > 0 {
            br.bits(suffix_size)? as i32
        } else {
            0
        };

        let mut level_code: i32 = (prefix.min(15) as i32) << suffix_length;
        level_code += suffix;
        if prefix >= 15 && suffix_length == 0 {
            level_code += 15;
        }
        if prefix >= 16 {
            level_code += (1i32 << (prefix - 3)) - 4096;
        }

        // ITU-T H.264 section 9.2.2: the first non-trailing level is
        // shifted by 2 when TrailingOnes < 3, and levelCode maps
        // even -> +(code/2 + 1), odd -> -((code + 1)/2).
        if i == t1 && t1 < 3 {
            level_code += 2;
        }
        let level = if level_code % 2 == 0 {
            (level_code / 2) + 1
        } else {
            -((level_code + 1) / 2)
        };
        level_decode[i] = level;

        // ITU-T H.264 section 9.2.2 suffixLength adaptation: the first
        // non-trailing level always moves suffixLength 0 -> 1; further
        // increments happen while |level| > 3 << (suffixLength - 1).
        if suffix_length == 0 {
            suffix_length = 1;
        }
        if suffix_length < 6 && level.abs() > (3i32 << (suffix_length - 1)) {
            suffix_length += 1;
        }
    }

    let total_zeros: u32 = if tc < max_num_coeff {
        match nc {
            NcKind::ChromaDc => {
                read_vlc(br, &vt.total_zeros_chroma_dc[tc - 1], tables::TOTAL_ZEROS_CHROMA_DC[tc - 1])?
            }
            NcKind::Normal(_) => read_vlc(br, &vt.total_zeros[tc - 1], tables::TOTAL_ZEROS[tc - 1])?,
        }
    } else {
        0
    };

    let mut zeros_left = total_zeros;
    let mut runs = [0u32; 16];
    for i in 0..tc.saturating_sub(1) {
        if zeros_left == 0 {
            runs[i] = 0;
        } else {
            let idx = (zeros_left.min(7) - 1) as usize;
            let run = read_vlc(br, &vt.run_before[idx], tables::RUN_BEFORE[idx])?;
            if run > zeros_left {
                return Err(corrupt("invalid_bitstream", "cavlc run_before exceeds zeros_left"));
            }
            runs[i] = run;
            zeros_left -= run;
        }
    }
    runs[tc - 1] = zeros_left;

    // Section 9.2.3 placement: level_decode[0] is the highest-frequency
    // coefficient, at scan position totalZeros + TotalCoeff - 1; each
    // subsequent level sits runs[i] + 1 positions lower.
    let mut pos: i32 = total_zeros as i32 + tc as i32 - 1;
    for i in 0..tc {
        if pos < 0 || pos as usize >= max_num_coeff {
            return Err(corrupt("invalid_bitstream", "cavlc coefficient position overflow"));
        }
        levels[pos as usize] = level_decode[i];
        pos -= runs[i] as i32 + 1;
    }

    Ok((levels, tc as u8))
}

/// Coefficients and per-block coefficient counts of the luma and chroma
/// residual of a macroblock without a separate luma DC block.
struct Residual {
    coeffs: MbCoeffs,
    tc_luma: [u8; 16],
    coded_luma: [bool; 16],
    coded_luma8: [bool; 4],
    tc_chroma: [u8; 8],
    coded_chroma: [bool; 8],
    tc_chroma_dc: [u8; 2],
    coded_chroma_dc: [bool; 2],
}

/// residual() of an I_NxN or inter macroblock (7.3.5.3): 4x4 or 8x8 luma
/// blocks per coded_block_pattern, then chroma DC and AC.
fn residual(
    dec: &Decoder,
    br: &mut BitReader,
    mb_addr: usize,
    use_8x8: bool,
    cbp_luma: u32,
    cbp_chroma: u32,
) -> R<Residual> {
    let mut coeffs = MbCoeffs::default();
    let mut tc_luma = [0u8; 16];
    let mut coded_luma = [false; 16];
    let mut coded_luma8 = [false; 4];
    let mut tc_chroma = [0u8; 8];
    let mut coded_chroma = [false; 8];
    let mut tc_chroma_dc = [0u8; 2];
    let mut coded_chroma_dc = [false; 2];

    if !use_8x8 {
        for b in 0..16 {
            let (bx, by) = crate::h264::luma4_pos(b);
            let slot = by * 4 + bx;
            let quad = (by / 2) * 2 + (bx / 2);
            if (cbp_luma >> quad) & 1 != 0 {
                let nc = nc_luma4(dec, mb_addr, bx, by, &tc_luma);
                let (levels, tc) = residual_block(br, 16, NcKind::Normal(nc))?;
                tc_luma[slot] = tc;
                coded_luma[slot] = tc > 0;
                coeffs.luma[slot] = levels;
            } else {
                tc_luma[slot] = 0;
                coded_luma[slot] = false;
            }
        }
    } else {
        for q in 0..4 {
            let qx = q % 2;
            let qy = q / 2;
            if (cbp_luma >> q) & 1 != 0 {
                let mut any = false;
                for s in 0..4 {
                    let sx = s % 2;
                    let sy = s / 2;
                    let bx = qx * 2 + sx;
                    let by = qy * 2 + sy;
                    let nc = nc_luma4(dec, mb_addr, bx, by, &tc_luma);
                    let (levels, tc) = residual_block(br, 16, NcKind::Normal(nc))?;
                    tc_luma[by * 4 + bx] = tc;
                    coded_luma[by * 4 + bx] = tc > 0;
                    if tc > 0 {
                        any = true;
                    }
                    // CAVLC codes an 8x8 block as four 4x4 sub-blocks
                    // whose scan sequences interleave into the 8x8 scan:
                    // the coefficient at sub-block s, 4x4 scan position i
                    // belongs at 8x8 raster position ZIGZAG_8X8[4*i + s].
                    for i in 0..16 {
                        let raster = tables::ZIGZAG_8X8[4 * i + s] as usize;
                        coeffs.luma8[q][raster] = levels[i];
                    }
                }
                coded_luma8[q] = any;
            } else {
                for s in 0..4 {
                    let sx = s % 2;
                    let sy = s / 2;
                    let bx = qx * 2 + sx;
                    let by = qy * 2 + sy;
                    tc_luma[by * 4 + bx] = 0;
                    coded_luma[by * 4 + bx] = false;
                }
                coded_luma8[q] = false;
            }
        }
    }

    if cbp_chroma >= 1 {
        for c in 0..2 {
            let (levels, tc) = residual_block(br, 4, NcKind::ChromaDc)?;
            coeffs.chroma_dc[c] = [levels[0], levels[1], levels[2], levels[3]];
            tc_chroma_dc[c] = tc;
            coded_chroma_dc[c] = tc > 0;
        }
        if cbp_chroma == 2 {
            for c in 0..2 {
                for b in 0..4 {
                    let bx = b % 2;
                    let by = b / 2;
                    let nc = nc_chroma_ac(dec, mb_addr, c, bx, by, &tc_chroma);
                    let (levels, tc) = residual_block(br, 15, NcKind::Normal(nc))?;
                    tc_chroma[c * 4 + b] = tc;
                    coded_chroma[c * 4 + b] = tc > 0;
                    for i in 0..15 {
                        coeffs.chroma[c * 4 + b][1 + i] = levels[i];
                    }
                }
            }
        }
    }

    Ok(Residual { coeffs, tc_luma, coded_luma, coded_luma8, tc_chroma, coded_chroma, tc_chroma_dc, coded_chroma_dc })
}

/// mb_pred() / sub_mb_pred() syntax elements under CAVLC (7.3.5.1,
/// 7.3.5.2): ue(v) sub_mb_type, te(v) reference indices, se(v) motion
/// vector differences. No element depends on neighbouring data.
struct CavlcPred<'a, 'b> {
    br: &'a mut BitReader<'b>,
    num_ref_idx_active: [u32; 2],
}

impl PredSyntax for CavlcPred<'_, '_> {
    fn sub_mb_type(&mut self) -> R<u32> {
        self.br.ue()
    }
    fn ref_idx(&mut self, list: usize, _x: usize, _y: usize, _cur: &[[i8; 16]; 2]) -> R<u32> {
        self.br.te(self.num_ref_idx_active[list] - 1)
    }
    fn mvd(&mut self, _list: usize, _comp: usize, _x: usize, _y: usize, _cur: &[[[u8; 2]; 16]; 2]) -> R<i32> {
        self.br.se()
    }
}

/// An inter macroblock of a P slice (mb_type 0..=4) or a B slice
/// (mb_type 0..=22) that is not skipped.
fn decode_inter(
    dec: &mut Decoder,
    br: &mut BitReader,
    mb_addr: usize,
    qp_prev: i32,
    mb_type: u32,
) -> R<MbCoeffs> {
    let is_b = dec.slice_kind == SliceKind::B;
    let mut im = if is_b { InterMb::from_b_type(mb_type) } else { InterMb::from_p_type(mb_type) };
    // P_8x8ref0: every reference index is 0 and none is coded.
    let ref0 = !is_b && mb_type == 4;

    let mut mvd_abs = [[[0u8; 2]; 16]; 2];
    if !im.direct16 {
        let mut syn = CavlcPred { br: &mut *br, num_ref_idx_active: dec.num_ref_idx_active };
        mvd_abs = inter::parse_pred(dec, &mut im, ref0, &mut syn)?;
    }

    let cbp_code = br.ue()?;
    if cbp_code > 47 {
        return Err(corrupt("invalid_bitstream", "invalid coded_block_pattern"));
    }
    let cbp_val = INTER_CBP_TABLE[cbp_code as usize];
    let cbp_luma: u32 = (cbp_val & 0xF) as u32;
    let cbp_chroma: u32 = (cbp_val >> 4) as u32;

    let mut use_8x8 = false;
    if cbp_luma != 0
        && dec.pps.transform_8x8_mode_flag
        && im.allows_8x8_transform(dec.sps.direct_8x8_inference_flag)
    {
        use_8x8 = br.bit()? != 0;
    }

    let mut qp = qp_prev;
    let mut delta_nonzero = false;
    let res = if cbp_luma != 0 || cbp_chroma != 0 {
        let d = br.se()?;
        delta_nonzero = d != 0;
        qp = ((qp_prev + d) % 52 + 52) % 52;
        residual(dec, br, mb_addr, use_8x8, cbp_luma, cbp_chroma)?
    } else {
        Residual {
            coeffs: MbCoeffs::default(),
            tc_luma: [0; 16],
            coded_luma: [false; 16],
            coded_luma8: [false; 4],
            tc_chroma: [0; 8],
            coded_chroma: [false; 8],
            tc_chroma_dc: [0; 2],
            coded_chroma_dc: [false; 2],
        }
    };
    dec.prev_mb_qp_delta_nonzero = delta_nonzero;

    {
        let m = &mut dec.pic.mbs[mb_addr];
        m.slice_id = dec.slice_id;
        m.kind = MbKind::Inter;
        m.qp = qp;
        m.qp_cb = 0;
        m.qp_cr = 0;
        m.cbp = cbp_luma | (cbp_chroma << 4);
        m.use_8x8 = use_8x8;
        m.intra4_modes = [0; 16];
        m.intra8_modes = [0; 4];
        m.intra16_mode = 0;
        m.chroma_mode = 0;
        m.tc_luma = res.tc_luma;
        m.tc_luma_dc = 0;
        m.tc_chroma = res.tc_chroma;
        m.tc_chroma_dc = res.tc_chroma_dc;
        m.coded_luma = res.coded_luma;
        m.coded_luma8 = res.coded_luma8;
        m.coded_chroma = res.coded_chroma;
        m.coded_chroma_dc = res.coded_chroma_dc;
        m.mvd = mvd_abs;
        m.direct16 = im.direct16;
    }
    inter::derive_motion(dec, mb_addr, &im)?;
    dec.pic.mbs[mb_addr].present = true;
    Ok(res.coeffs)
}

fn decode_inxn(dec: &mut Decoder, br: &mut BitReader, mb_addr: usize, qp_prev: i32) -> R<MbCoeffs> {
    let mut use_8x8 = false;
    if dec.pps.transform_8x8_mode_flag {
        use_8x8 = br.bit()? != 0;
    }

    let mut intra4_modes = [0u8; 16];
    let mut intra8_modes = [0u8; 4];

    if use_8x8 {
        for q in 0..4 {
            let qx = q % 2;
            let qy = q / 2;
            let prev_flag = br.bit()? != 0;
            let rem = if !prev_flag { Some(br.bits(3)?) } else { None };
            let a = left_mode8(dec, mb_addr, qx, qy, &intra8_modes);
            let b = top_mode8(dec, mb_addr, qx, qy, &intra8_modes);
            let mpm = if let (Some(x), Some(y)) = (a, b) { x.min(y) } else { 2 };
            let m = if prev_flag {
                mpm
            } else {
                let r = rem.unwrap() as i32;
                if r < mpm {
                    r
                } else {
                    r + 1
                }
            };
            intra8_modes[q] = m as u8;
            for dy in 0..2 {
                for dx in 0..2 {
                    let bx = qx * 2 + dx;
                    let by = qy * 2 + dy;
                    intra4_modes[by * 4 + bx] = m as u8;
                }
            }
        }
    } else {
        for b in 0..16 {
            let (bx, by) = crate::h264::luma4_pos(b);
            let prev_flag = br.bit()? != 0;
            let rem = if !prev_flag { Some(br.bits(3)?) } else { None };
            let a = left_mode4(dec, mb_addr, bx, by, &intra4_modes);
            let bb = top_mode4(dec, mb_addr, bx, by, &intra4_modes);
            let mpm = if let (Some(x), Some(y)) = (a, bb) { x.min(y) } else { 2 };
            let m = if prev_flag {
                mpm
            } else {
                let r = rem.unwrap() as i32;
                if r < mpm {
                    r
                } else {
                    r + 1
                }
            };
            intra4_modes[by * 4 + bx] = m as u8;
        }
    }

    let chroma_mode_val = br.ue()?;
    if chroma_mode_val > 3 {
        return Err(corrupt("invalid_bitstream", "invalid intra_chroma_pred_mode"));
    }

    let cbp_code = br.ue()?;
    if cbp_code > 47 {
        return Err(corrupt("invalid_bitstream", "invalid coded_block_pattern"));
    }
    let cbp_val = INTRA_CBP_TABLE[cbp_code as usize];
    let cbp_luma: u32 = (cbp_val & 0xF) as u32;
    let cbp_chroma: u32 = (cbp_val >> 4) as u32;

    let mut qp = qp_prev;
    let mut delta_nonzero = false;
    if cbp_luma != 0 || cbp_chroma != 0 {
        let d = br.se()?;
        delta_nonzero = d != 0;
        qp = ((qp_prev + d) % 52 + 52) % 52;
    }
    dec.prev_mb_qp_delta_nonzero = delta_nonzero;

    let Residual { coeffs, tc_luma, coded_luma, coded_luma8, tc_chroma, coded_chroma, tc_chroma_dc, coded_chroma_dc } =
        residual(dec, br, mb_addr, use_8x8, cbp_luma, cbp_chroma)?;

    {
        let m = &mut dec.pic.mbs[mb_addr];
        m.present = true;
        m.slice_id = dec.slice_id;
        m.kind = MbKind::INxN;
        m.qp = qp;
        m.qp_cb = 0;
        m.qp_cr = 0;
        m.cbp = (cbp_luma as u32) | ((cbp_chroma as u32) << 4);
        m.use_8x8 = use_8x8;
        m.intra4_modes = intra4_modes;
        m.intra8_modes = intra8_modes;
        m.intra16_mode = 0;
        m.chroma_mode = chroma_mode_val as u8;
        m.tc_luma = tc_luma;
        m.tc_luma_dc = 0;
        m.tc_chroma = tc_chroma;
        m.tc_chroma_dc = tc_chroma_dc;
        m.coded_luma = coded_luma;
        m.coded_luma8 = coded_luma8;
        m.coded_chroma = coded_chroma;
        m.coded_chroma_dc = coded_chroma_dc;
    }
    Ok(coeffs)
}

fn decode_i16(
    dec: &mut Decoder,
    br: &mut BitReader,
    mb_addr: usize,
    qp_prev: i32,
    mb_type: u32,
) -> R<MbCoeffs> {
    let v = mb_type - 1;
    let intra16_mode = (v % 4) as u8;
    let chroma_cbp = (v / 4) % 3;
    let cbp_luma: u32 = if v >= 12 { 0xF } else { 0 };
    let cbp_chroma: u32 = chroma_cbp;

    let chroma_mode_val = br.ue()?;
    if chroma_mode_val > 3 {
        return Err(corrupt("invalid_bitstream", "invalid intra_chroma_pred_mode"));
    }

    let d = br.se()?;
    let delta_nonzero = d != 0;
    let qp = ((qp_prev + d) % 52 + 52) % 52;
    dec.prev_mb_qp_delta_nonzero = delta_nonzero;

    let mut coeffs = MbCoeffs::default();
    let mut tc_luma = [0u8; 16];
    let mut coded_luma = [false; 16];
    let coded_luma8 = [false; 4];
    let mut tc_chroma = [0u8; 8];
    let mut coded_chroma = [false; 8];
    let mut tc_chroma_dc = [0u8; 2];
    let mut coded_chroma_dc = [false; 2];

    // Luma DC block (always present for I_16x16).
    let nc_dc = nc_luma_dc(dec, mb_addr);
    let (dc_levels, dc_tc) = residual_block(br, 16, NcKind::Normal(nc_dc))?;
    coeffs.luma_dc = dc_levels;
    coeffs.has_luma_dc = true;
    let tc_luma_dc = dc_tc;

    // Luma AC blocks.
    for b in 0..16 {
        let (bx, by) = crate::h264::luma4_pos(b);
        let slot = by * 4 + bx;
        let quad = (by / 2) * 2 + (bx / 2);
        if (cbp_luma >> quad) & 1 != 0 {
            let nc = nc_luma4(dec, mb_addr, bx, by, &tc_luma);
            let (levels, tc) = residual_block(br, 15, NcKind::Normal(nc))?;
            tc_luma[slot] = tc;
            coded_luma[slot] = tc > 0;
            for i in 0..15 {
                coeffs.luma[slot][1 + i] = levels[i];
            }
        } else {
            tc_luma[slot] = 0;
            coded_luma[slot] = false;
        }
    }

    if cbp_chroma >= 1 {
        for c in 0..2 {
            let (levels, tc) = residual_block(br, 4, NcKind::ChromaDc)?;
            coeffs.chroma_dc[c] = [levels[0], levels[1], levels[2], levels[3]];
            tc_chroma_dc[c] = tc;
            coded_chroma_dc[c] = tc > 0;
        }
        if cbp_chroma == 2 {
            for c in 0..2 {
                for b in 0..4 {
                    let bx = b % 2;
                    let by = b / 2;
                    let nc = nc_chroma_ac(dec, mb_addr, c, bx, by, &tc_chroma);
                    let (levels, tc) = residual_block(br, 15, NcKind::Normal(nc))?;
                    tc_chroma[c * 4 + b] = tc;
                    coded_chroma[c * 4 + b] = tc > 0;
                    for i in 0..15 {
                        coeffs.chroma[c * 4 + b][1 + i] = levels[i];
                    }
                }
            }
        }
    }

    {
        let m = &mut dec.pic.mbs[mb_addr];
        m.present = true;
        m.slice_id = dec.slice_id;
        m.kind = MbKind::I16;
        m.qp = qp;
        m.qp_cb = 0;
        m.qp_cr = 0;
        m.cbp = (cbp_luma as u32) | ((cbp_chroma as u32) << 4);
        m.use_8x8 = false;
        m.intra4_modes = [0; 16];
        m.intra8_modes = [0; 4];
        m.intra16_mode = intra16_mode;
        m.chroma_mode = chroma_mode_val as u8;
        m.tc_luma = tc_luma;
        m.tc_luma_dc = tc_luma_dc;
        m.tc_chroma = tc_chroma;
        m.tc_chroma_dc = tc_chroma_dc;
        m.coded_luma = coded_luma;
        m.coded_luma8 = coded_luma8;
        m.coded_chroma = coded_chroma;
        m.coded_chroma_dc = coded_chroma_dc;
    }
    Ok(coeffs)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 16 bits of `pattern` followed by `fill` bytes.
    fn stream(pattern: u16, fill: u8) -> [u8; 8] {
        let p = pattern.to_be_bytes();
        [p[0], p[1], fill, fill, fill, fill, fill, fill]
    }

    /// The table lookup and the bit-by-bit search must agree on the
    /// code found and on the number of bits consumed, for every table
    /// and bit pattern.
    fn check(fast: &Vlc, slow: &dyn Fn(&mut BitReader) -> Option<usize>, patterns: impl Iterator<Item = u16>) {
        for pat in patterns {
            for fill in [0x00u8, 0xff] {
                let data = stream(pat, fill);
                let mut a = BitReader::new(&data);
                let mut b = BitReader::new(&data);
                let want = slow(&mut b);
                match fast.read(&mut a) {
                    Some(i) => {
                        assert_eq!(Some(i), want, "pattern {pat:016b}");
                        assert_eq!(a.pos_bits(), b.pos_bits(), "pattern {pat:016b}");
                    }
                    // The decoder falls back to the search here.
                    None => assert_eq!(a.pos_bits(), 0),
                }
            }
        }
    }

    #[test]
    fn vlc_lookup_matches_the_bit_by_bit_search() {
        let vt = vlc_tables();
        for (which, table) in COEFF_TOKEN_TABLES.iter().enumerate() {
            let slow = |br: &mut BitReader| {
                match_coeff_token(br, table)
                    .ok()
                    .and_then(|(tc, t1)| table.iter().position(|e| e.2 == tc && e.3 == t1))
            };
            // Every 16-bit pattern: no coeff_token code is longer.
            check(&vt.coeff_token[which], &slow, 0..=u16::MAX);
            // Every code resolves through the lookup.
            for (i, &(code, len, _, _)) in table.iter().enumerate() {
                let data = stream((code << (16 - len as u32)) as u16, 0);
                assert_eq!(vt.coeff_token[which].read(&mut BitReader::new(&data)), Some(i));
            }
        }
        let plain: [(&[Vlc], &[&'static [(u32, u8)]]); 3] = [
            (&vt.total_zeros, tables::TOTAL_ZEROS),
            (&vt.total_zeros_chroma_dc, tables::TOTAL_ZEROS_CHROMA_DC),
            (&vt.run_before, tables::RUN_BEFORE),
        ];
        for (fast, slow_tables) in plain {
            assert_eq!(fast.len(), slow_tables.len());
            for (f, &t) in fast.iter().zip(slow_tables) {
                let slow = |br: &mut BitReader| match_vlc(br, t).ok().map(|v| v as usize);
                // These codes are at most 11 bits long.
                check(f, &slow, (0..=0x0fffu16).map(|p| p << 4));
                for (i, &(code, len)) in t.iter().enumerate() {
                    let data = stream((code << (16 - len as u32)) as u16, 0);
                    assert_eq!(f.read(&mut BitReader::new(&data)), Some(i));
                }
            }
        }
    }

    /// Multi-bit reads return what bit-by-bit reads return, including
    /// at the end of the data.
    #[test]
    fn bit_reader_fast_paths_match_single_bit_reads() {
        let mut state = 0x2545_f491u32;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state
        };
        for _ in 0..2000 {
            let len = (next() % 12) as usize;
            // Mostly small values so that short exp-golomb codes are common.
            let data: Vec<u8> = (0..len).map(|_| (next() >> (next() % 8)) as u8).collect();
            let start = (next() % 9) as usize;
            let n = next() % 33;

            let mut a = BitReader::new(&data);
            let mut b = BitReader::new(&data);
            for _ in 0..start.min(len * 8) {
                a.bit().ok().unwrap();
                b.bit().ok().unwrap();
            }
            let fast = a.bits(n).ok();
            let mut slow = Some(0u32);
            for _ in 0..n {
                slow = match (slow, b.bit()) {
                    (Some(v), Ok(bit)) => Some((v << 1) | bit),
                    _ => None,
                };
            }
            assert_eq!(fast, slow);

            let mut a = BitReader::new(&data);
            let mut b = BitReader::new(&data);
            for _ in 0..start.min(len * 8) {
                a.bit().ok().unwrap();
                b.bit().ok().unwrap();
            }
            let fast = a.ue().ok();
            let slow = (|| {
                let mut zeros = 0u32;
                while b.bit().ok()? == 0 {
                    zeros += 1;
                    if zeros > 31 {
                        return None;
                    }
                }
                let mut suffix = 0u64;
                for _ in 0..zeros {
                    suffix = (suffix << 1) | b.bit().ok()? as u64;
                }
                u32::try_from((1u64 << zeros) - 1 + suffix).ok()
            })();
            assert_eq!(fast, slow);
            if fast.is_some() {
                assert_eq!(a.pos_bits(), b.pos_bits());
            }
        }
    }
}
