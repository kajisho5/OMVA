//! CAVLC entropy decoder for H.264 I, P and B slices (8-bit 4:2:0,
//! frames and fields). Implements macroblock_layer(), mb_pred(), sub_mb_pred()
//! and residual() parsing per ITU-T H.264 §7.3.5 and §9.2 for I_NxN,
//! I_16x16, I_PCM and inter macroblocks. Skipped macroblocks carry no
//! syntax and are handled by the slice loop.

use crate::h264::inter::{self, InterMb, PredSyntax};
use crate::h264::tables;
use crate::h264::transform::{Block, Coefficients};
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

pub fn decode_mb_cavlc(dec: &mut Decoder, br: &mut BitReader, mb_addr: usize, coeffs: &mut Coefficients) -> R<()> {
    let mb_type = br.ue()?;

    let qp_prev = crate::h264::qp_pred(dec, mb_addr);

    // Tables 7-13 / 7-14: in P and B slices the intra macroblock types
    // follow the inter ones, offset by 5 and 23.
    let intra_type = match dec.slice_kind {
        SliceKind::I => mb_type,
        SliceKind::P => {
            if mb_type < 5 {
                return decode_inter(dec, br, mb_addr, qp_prev, mb_type, coeffs);
            }
            mb_type - 5
        }
        SliceKind::B => {
            if mb_type < 23 {
                return decode_inter(dec, br, mb_addr, qp_prev, mb_type, coeffs);
            }
            mb_type - 23
        }
    };

    if intra_type == 25 {
        return decode_ipcm(dec, br, mb_addr, qp_prev);
    } else if intra_type == 0 {
        return decode_inxn(dec, br, mb_addr, qp_prev, coeffs);
    } else if (1..=24).contains(&intra_type) {
        return decode_i16(dec, br, mb_addr, qp_prev, intra_type, coeffs);
    }
    Err(corrupt("invalid_bitstream", "invalid mb_type"))
}

fn decode_ipcm(dec: &mut Decoder, br: &mut BitReader, mb_addr: usize, qp_prev: i32) -> R<()> {
    br.align_to_byte();
    let mut samples = [0; 384];
    for sample in &mut samples {
        *sample = br.byte()?;
    }
    crate::h264::store_pcm(dec, mb_addr, &samples, qp_prev);
    Ok(())
}

fn calc_nc(a: Option<u8>, b: Option<u8>) -> i32 {
    match (a, b) {
        (Some(x), Some(y)) => ((x as i32) + (y as i32) + 1) >> 1,
        (Some(x), None) => x as i32,
        (None, Some(y)) => y as i32,
        (None, None) => 0,
    }
}

/// For 4:2:0 chroma, each 4x4 block spans eight luma samples in both
/// directions. In MBAFF each left row can refer to a different block.
fn adjacent_tc(dec: &Decoder, mb_addr: usize, x: i32, y: i32, c: Option<usize>) -> Option<u8> {
    let size = if c.is_some() { 8 } else { 4 };
    let (x, y) = ((x * size).max(-1), (y * size).max(-1));
    let (m, x, y) = if dec.mbaff {
        let (m, x, y, _) = dec.neighbour_info(mb_addr, x, y)?;
        (m, x, y)
    } else {
        let i = dec.neighbour(mb_addr, x.min(0), y.min(0))?;
        (&dec.pic.mbs[i], (x & 15) as usize, (y & 15) as usize)
    };
    if m.slice_id != dec.slice_id { return None; }
    Some(match c {
        None => m.tc_luma[y / 4 * 4 + x / 4],
        Some(c) => m.tc_chroma[c * 4 + y / 8 * 2 + x / 8],
    })
}

fn nc_luma4(dec: &Decoder, mb_addr: usize, bx: usize, by: usize, local: &[u8; 16]) -> i32 {
    let a = if bx > 0 {
        Some(local[by * 4 + bx - 1])
    } else {
        adjacent_tc(dec, mb_addr, -1, by as i32, None)
    };
    let b = if by > 0 {
        Some(local[(by - 1) * 4 + bx])
    } else {
        adjacent_tc(dec, mb_addr, bx as i32, -1, None)
    };
    calc_nc(a, b)
}
fn nc_luma_dc(dec: &Decoder, mb_addr: usize) -> i32 {
    // Section 9.2.1: the I_16x16 luma DC block takes its nC from the
    // neighbouring 4x4 blocks A = (-1, 0) and B = (0, -1) relative to the
    // macroblock's top-left 4x4 block, i.e. the left MB's block (3, 0)
    // and the top MB's block (0, 3) TotalCoeff values.
    let a = adjacent_tc(dec, mb_addr, -1, 0, None);
    let b = adjacent_tc(dec, mb_addr, 0, -1, None);
    calc_nc(a, b)
}
fn nc_chroma_ac(dec: &Decoder, mb_addr: usize, c: usize, bx: usize, by: usize, local: &[u8; 8]) -> i32 {
    let base = c * 4;
    let a = if bx > 0 {
        Some(local[base + by * 2 + bx - 1])
    } else {
        adjacent_tc(dec, mb_addr, -1, by as i32, Some(c))
    };
    let b = if by > 0 {
        Some(local[base + (by - 1) * 2 + bx])
    } else {
        adjacent_tc(dec, mb_addr, bx as i32, -1, Some(c))
    };
    calc_nc(a, b)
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

/// One residual_block_cavlc (§7.3.5.3.2) with at most `max_num_coeff` levels.
/// The one at the position p of the block goes to `first + step * p`. Returns
/// how many there are, and whether one of them is behind position 0.
fn residual_block<const N: usize>(
    br: &mut BitReader,
    max_num_coeff: usize,
    nc: NcKind,
    block: &mut Block<N>,
    (first, step): (usize, usize),
    field: bool,
) -> R<(u8, bool)> {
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
    if total_coeffs == 0 {
        return Ok((0, false));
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
                if prefix > 28 {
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
    let is_behind = first as i32 + pos > 0;
    for i in 0..tc {
        if pos < 0 || pos as usize >= max_num_coeff {
            return Err(corrupt("invalid_bitstream", "cavlc coefficient position overflow"));
        }
        block.put_scanned(field, first + step * pos as usize, level_decode[i]);
        pos -= runs[i] as i32 + 1;
    }

    Ok((tc as u8, is_behind))
}

/// residual() of a macroblock (§7.3.5.3): the luma DC levels of an Intra_16x16
/// macroblock, the 4x4 or 8x8 luma blocks and the chroma blocks that
/// coded_block_pattern names. The number of levels of each block goes to `info`.
fn residual(dec: &Decoder, br: &mut BitReader, mb_addr: usize, info: &mut MbInfo, coeffs: &mut Coefficients) -> R<()> {
    let (scale, quantiser) = (&dec.scale, dec.quantiser(info.kind == MbKind::Inter, info.qp));
    let is_i16 = info.kind == MbKind::I16;
    if is_i16 {
        let nc = nc_luma_dc(dec, mb_addr);
        coeffs.luma_dc(scale, quantiser, |block| {
            info.tc_luma_dc = residual_block(br, 16, NcKind::Normal(nc), block, (0, 1), dec.field_mb)?.0;
            Ok(())
        })?;
    }
    for q in 0..4 {
        if info.cbp >> q & 1 == 0 {
            continue;
        }
        if info.use_8x8 {
            // The scan of an 8x8 block goes round four blocks of 16 levels.
            let mut block = coeffs.luma8(q, scale, quantiser);
            let (mut any, mut ac) = (false, false);
            for s in 0..4 {
                let (x, y) = crate::h264::luma4_pos(4 * q + s);
                let nc = NcKind::Normal(nc_luma4(dec, mb_addr, x, y, &info.tc_luma));
                let (total, is_behind) = residual_block(br, 16, nc, &mut block, (s, 4), dec.field_mb)?;
                info.tc_luma[y * 4 + x] = total;
                (any, ac) = (any | (total > 0), ac | is_behind);
            }
            block.finish()?;
            if any {
                coeffs.use_luma(4 * q, ac);
            }
            continue;
        }
        for b in 4 * q..4 * q + 4 {
            let (x, y) = crate::h264::luma4_pos(b);
            let nc = NcKind::Normal(nc_luma4(dec, mb_addr, x, y, &info.tc_luma));
            let (count, first) = if is_i16 { (15, 1) } else { (16, 0) };
            let mut block = coeffs.luma4(b, scale, quantiser);
            let (total, is_behind) = residual_block(br, count, nc, &mut block, (first, 1), dec.field_mb)?;
            block.finish()?;
            if total > 0 {
                coeffs.use_luma(b, is_behind);
            }
            info.tc_luma[y * 4 + x] = total;
        }
    }
    if info.cbp >> 4 > 0 {
        for c in 0..2 {
            coeffs.chroma_dc(c, scale, quantiser, |block| {
                info.tc_chroma_dc[c] = residual_block(br, 4, NcKind::ChromaDc, block, (0, 1), dec.field_mb)?.0;
                Ok(())
            })?;
        }
    }
    if info.cbp >> 4 > 1 {
        for c in 0..2 {
            for b in 0..4 {
                let nc = nc_chroma_ac(dec, mb_addr, c, b % 2, b / 2, &info.tc_chroma);
                let mut block = coeffs.chroma(c, b, scale, quantiser);
                let (total, _) = residual_block(br, 15, NcKind::Normal(nc), &mut block, (1, 1), dec.field_mb)?;
                block.finish()?;
                if total > 0 {
                    coeffs.use_chroma(c, b);
                }
                info.tc_chroma[c * 4 + b] = total;
            }
        }
    }
    Ok(())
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
    coeffs: &mut Coefficients,
) -> R<()> {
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

    let mut use_8x8 = false;
    if cbp_val & 15 != 0
        && dec.pps.transform_8x8_mode_flag
        && im.allows_8x8_transform(dec.sps.direct_8x8_inference_flag)
    {
        use_8x8 = br.bit()? != 0;
    }

    let mut info = MbInfo {
        slice_id: dec.slice_id,
        kind: MbKind::Inter,
        qp: qp_prev,
        cbp: cbp_val as u32,
        use_8x8,
        mvd: mvd_abs,
        direct16: im.direct16,
        ..Default::default()
    };
    dec.prev_mb_qp_delta_nonzero = false;
    if info.cbp != 0 {
        info.qp = next_qp(dec, br, qp_prev)?;
        residual(dec, br, mb_addr, &mut info, coeffs)?;
    }
    dec.pic.mbs[mb_addr] = info;
    inter::derive_motion(dec, mb_addr, &im)?;
    dec.pic.mbs[mb_addr].present = true;
    Ok(())
}

/// QP_Y after mb_qp_delta (§7.4.5).
fn next_qp(dec: &mut Decoder, br: &mut BitReader, qp_prev: i32) -> R<i32> {
    let delta = br.se()?;
    dec.prev_mb_qp_delta_nonzero = delta != 0;
    Ok((qp_prev as i64 + delta as i64).rem_euclid(52) as i32)
}

fn decode_inxn(
    dec: &mut Decoder,
    br: &mut BitReader,
    mb_addr: usize,
    qp_prev: i32,
    coeffs: &mut Coefficients,
) -> R<()> {
    let mut use_8x8 = false;
    if dec.pps.transform_8x8_mode_flag {
        use_8x8 = br.bit()? != 0;
    }

    let intra4_modes = crate::h264::pred::intra_modes(dec, mb_addr, use_8x8, || {
        let is_predicted = br.bit()? != 0;
        Ok(if is_predicted { None } else { Some(br.bits(3)? as u8) })
    })?;

    let chroma_mode_val = br.ue()?;
    if chroma_mode_val > 3 {
        return Err(corrupt("invalid_bitstream", "invalid intra_chroma_pred_mode"));
    }

    let cbp_code = br.ue()?;
    if cbp_code > 47 {
        return Err(corrupt("invalid_bitstream", "invalid coded_block_pattern"));
    }
    let cbp_val = INTRA_CBP_TABLE[cbp_code as usize];

    let mut info = MbInfo {
        present: true,
        slice_id: dec.slice_id,
        kind: MbKind::INxN,
        qp: qp_prev,
        cbp: cbp_val as u32,
        use_8x8,
        intra4_modes,
        chroma_mode: chroma_mode_val as u8,
        ..Default::default()
    };
    dec.prev_mb_qp_delta_nonzero = false;
    if info.cbp != 0 {
        info.qp = next_qp(dec, br, qp_prev)?;
        residual(dec, br, mb_addr, &mut info, coeffs)?;
    }
    dec.pic.mbs[mb_addr] = info;
    Ok(())
}

fn decode_i16(
    dec: &mut Decoder,
    br: &mut BitReader,
    mb_addr: usize,
    qp_prev: i32,
    mb_type: u32,
    coeffs: &mut Coefficients,
) -> R<()> {
    // Table 7-11
    let v = mb_type - 1;
    let chroma_mode = br.ue()?;
    if chroma_mode > 3 {
        return Err(corrupt("invalid_bitstream", "invalid intra_chroma_pred_mode"));
    }
    let mut info = MbInfo {
        present: true,
        slice_id: dec.slice_id,
        kind: MbKind::I16,
        qp: next_qp(dec, br, qp_prev)?,
        cbp: (if v >= 12 { 15 } else { 0 }) | (v / 4 % 3) << 4,
        intra16_mode: (v % 4) as u8,
        chroma_mode: chroma_mode as u8,
        ..Default::default()
    };
    residual(dec, br, mb_addr, &mut info, coeffs)?;
    dec.pic.mbs[mb_addr] = info;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_scan_interleaves_the_four_cavlc_lists_before_placing_levels() {
        use crate::h264::transform::{LevelScale, Quantiser};
        let scale = LevelScale::new(&crate::h264::ScalingLists { l4: [[16; 16]; 6], l8: [[16; 64]; 6] });
        let q = Quantiser { inter: false, qp: [24; 3] };
        let mut coeffs = Coefficients::new();
        let mut expected = Coefficients::new();
        // coeff_token 01, sign 0, total_zeros 011. The second list's
        // position 1 is field index 5 (c30), zig-zag index 9.
        let mut br = BitReader::new(&[0b01001100]);
        let mut block = coeffs.luma8(0, &scale, q);
        assert_eq!(residual_block(&mut br, 16, NcKind::Normal(0), &mut block, (1, 4), true).unwrap(), (1, true));
        assert_eq!(br.pos_bits(), 6);
        expected.luma8(0, &scale, q).put(9, 1);
        assert!(coeffs.has_same_levels(&expected));
    }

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
