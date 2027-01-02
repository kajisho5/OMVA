//! CABAC entropy decoder for H.264 I, P and B slices (4:2:0, 8-bit,
//! frame and field macroblocks). Implementation of ITU-T H.264 §7.3.5 / §9.3.

use crate::h264::{Decoder, MbInfo, MbKind, SliceKind};
use crate::h264::inter::{InterMb, PredSyntax};
use crate::h264::transform::{Block, Coefficients};
use crate::h264::tables::{
    RANGE_TAB_LPS, TRANS_IDX_MPS, TRANS_IDX_LPS, CABAC_INIT_I,
    CABAC_INIT_PB0, CABAC_INIT_PB1, CABAC_INIT_PB2,
};
use crate::{R, corrupt};

#[path = "h264_cabac_choose.rs"]
pub mod choose;
#[path = "h264_cabac_write.rs"]
pub mod write;

// ---------------------------------------------------------------------
// significant/last ctxIdxInc tables for the 8x8 (luma 8x8) block category
// ---------------------------------------------------------------------
const SIG_8X8: [u8; 63] = [
    0, 1, 2, 3, 4, 5, 5, 4, 4, 3, 3, 4, 4, 4, 5, 5,
    4, 4, 4, 4, 3, 3, 6, 7, 7, 7, 8, 9, 10, 9, 8, 7,
    7, 6, 11, 12, 13, 11, 6, 7, 8, 9, 14, 10, 9, 8, 6, 11,
    12, 13, 11, 6, 9, 14, 10, 9, 11, 12, 13, 11, 14, 10, 12,
];
// Table 9-43 changes significant_coeff_flag for fields, but not
// last_significant_coeff_flag.
const FIELD_SIG_8X8: [u8; 63] = [
    0, 1, 1, 2, 2, 3, 3, 4, 5, 6, 7, 7, 7, 8, 4, 5,
    6, 9, 10, 10, 8, 11, 12, 11, 9, 9, 10, 10, 8, 11, 12, 11,
    9, 9, 10, 10, 8, 11, 12, 11, 9, 9, 10, 10, 8, 13, 13, 9,
    9, 10, 10, 8, 13, 13, 9, 9, 10, 10, 14, 14, 14, 14, 14,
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
// P and B slice syntax elements (Table 9-34).
const CTX_SKIP_P: usize = 11;
const CTX_SKIP_B: usize = 24;
const CTX_MB_TYPE_P: usize = 14;
const CTX_MB_TYPE_B: usize = 27;
const CTX_SUB_TYPE_P: usize = 21;
const CTX_SUB_TYPE_B: usize = 36;
const CTX_MVD_X: usize = 40;
const CTX_MVD_Y: usize = 47;
const CTX_REF_IDX: usize = 54;

// Residual-block context bases by block category (spec §9.3.3.1.1.8/9,
// Tables 9-34..9-43): cat 0 = I_16x16 luma DC, 1 = I_16x16 luma AC,
// 2 = luma 4x4, 3 = chroma DC, 4 = chroma AC, 5 = luma 8x8 (no
// coded_block_flag is signalled for cat 5).
const CBF_BASE: [usize; 5] = [85, 89, 93, 97, 101];
const SIG_BASE: [usize; 6] = [105, 120, 134, 149, 152, 402];
const LAST_BASE: [usize; 6] = [166, 181, 195, 210, 213, 417];
const FIELD_SIG_BASE: [usize; 6] = [277, 292, 306, 321, 324, 436];
const FIELD_LAST_BASE: [usize; 6] = [338, 353, 367, 382, 385, 451];
const ABS_BASE: [usize; 6] = [227, 237, 247, 257, 266, 426];

// ---------------------------------------------------------------------
// Arithmetic engine
// ---------------------------------------------------------------------
/// The number of context variables that 4:2:0 video uses is
/// 460. An array of 512 lets every index be masked instead of checked.
pub type Contexts = [u8; 512];

/// The registers of the arithmetic decoder. They are copied while a residual
/// block is read, so that they can stay in the processor's registers.
#[derive(Clone, Copy)]
struct Registers<'a> {
    data: &'a [u8],
    /// Index of the next byte of `data` that has not been loaded yet.
    byte_pos: usize,
    /// codIRange, from 256 to 510 before each decision.
    range: u32,
    /// codIOffset followed by `avail` bits read ahead of it:
    /// `low == (codIOffset << avail) | read-ahead bits`. Comparing `low`
    /// with `range << avail` is the same as comparing codIOffset with
    /// codIRange, and a renormalisation by n bits only lowers `avail`.
    /// codIOffset is always less than codIRange: `start` refuses other values,
    /// and nothing is decoded behind the end of a slice.
    low: u64,
    avail: u32,
}

pub struct CabacEngine<'a> {
    registers: Registers<'a>,
    /// pStateIdx * 2 + valMPS
    contexts: Contexts,
}

/// What a context variable becomes, by its value, and with 128 added for the
/// less probable symbol (Table 9-45, §9.3.3.2.1.1).
static NEXT: [u8; 256] = {
    let mut next = [0; 256];
    let mut i = 0;
    while i < 128 {
        let (state, mps) = (i / 2, i as u8 % 2);
        next[i] = TRANS_IDX_MPS[state] * 2 + mps;
        next[128 + i] = TRANS_IDX_LPS[state] * 2 + if state == 0 { 1 - mps } else { mps };
        i += 1;
    }
    next
};

impl<'a> Registers<'a> {
    /// §9.3.1.2: codIRange = 510, and codIOffset = the next 9 bits, which are
    /// neither 510 nor 511.
    fn start(data: &'a [u8], byte_pos: usize) -> R<Registers<'a>> {
        let mut r = Registers { data, byte_pos, range: 510, low: 0, avail: 0 };
        r.refill();
        r.avail -= 9;
        if r.low >> r.avail >= 510 {
            return Err(corrupt("invalid_bitstream", "invalid start of the arithmetic decoder"));
        }
        Ok(r)
    }

    /// Position, in bits from the start of `data`, of the next bit the
    /// arithmetic decoder has not consumed.
    fn bit_pos(&self) -> usize {
        self.byte_pos * 8 - self.avail as usize
    }

    /// Load four more bytes below the bits already held. Bytes past the end of
    /// the data read as zero.
    #[inline(always)]
    fn refill(&mut self) {
        let four = match self.data.get(self.byte_pos..).and_then(|rest| rest.first_chunk::<4>()) {
            Some(bytes) => *bytes,
            None => self.last_bytes(),
        };
        self.low = self.low << 32 | u32::from_be_bytes(four) as u64;
        self.avail += 32;
        self.byte_pos += 4;
    }

    #[cold]
    fn last_bytes(&self) -> [u8; 4] {
        std::array::from_fn(|i| self.data.get(self.byte_pos + i).copied().unwrap_or(0))
    }

    /// DecodeDecision (§9.3.3.2.1) without a jump that depends on the symbol,
    /// because the processor could not predict it.
    #[inline(always)]
    fn decision(&mut self, contexts: &mut Contexts, ctx: usize) -> bool {
        if self.avail < 16 {
            self.refill();
        }
        let context = contexts[ctx & 511] as usize & 127;
        let lps = RANGE_TAB_LPS[context >> 1][(self.range >> 6 & 3) as usize] as u32;
        let mps = self.range.wrapping_sub(lps);
        let bound = (mps as u64).wrapping_shl(self.avail);
        let is_lps = self.low >= bound;
        let all = (is_lps as u64).wrapping_neg();
        self.low = self.low.wrapping_sub(bound & all);
        let range = mps ^ ((mps ^ lps) & all as u32);
        contexts[ctx & 511] = NEXT[context | (is_lps as usize) << 7];
        // RenormD: shift until codIRange is at least 256.
        let n = (range | 1).leading_zeros().wrapping_sub(23);
        self.range = range.wrapping_shl(n);
        self.avail = self.avail.wrapping_sub(n);
        (context & 1 != 0) ^ is_lps
    }

    /// DecodeBypass (§9.3.3.2.3)
    #[inline(always)]
    fn bypass(&mut self) -> bool {
        if self.avail < 16 {
            self.refill();
        }
        self.avail = self.avail.wrapping_sub(1);
        let bound = (self.range as u64).wrapping_shl(self.avail);
        let bin = self.low >= bound;
        self.low = self.low.wrapping_sub(bound & (bin as u64).wrapping_neg());
        bin
    }

    /// DecodeTerminate (§9.3.3.2.2.3). Behind a bin of 1 the registers are not
    /// used any more.
    fn terminate(&mut self) -> bool {
        if self.avail < 16 {
            self.refill();
        }
        self.range -= 2;
        if self.low >= (self.range as u64) << self.avail {
            return true;
        }
        let n = self.range.leading_zeros() - 23;
        self.range <<= n;
        self.avail -= n;
        false
    }
}

/// The context variables at the start of a slice (9.3.1.1): I slices use their
/// own table, P and B slices the table selected by cabac_init_idc.
fn initial_contexts(slice_qp: i32, kind: SliceKind, cabac_init_idc: u32) -> R<Contexts> {
    let table: &[(i16, i16); 460] = match (kind, cabac_init_idc) {
        (SliceKind::I, _) => &CABAC_INIT_I,
        (_, 0) => &CABAC_INIT_PB0,
        (_, 1) => &CABAC_INIT_PB1,
        (_, 2) => &CABAC_INIT_PB2,
        _ => return Err(corrupt("invalid_bitstream", "cabac_init_idc out of range")),
    };
    let mut contexts = [0; 512];
    for (context, &(m, n)) in contexts.iter_mut().zip(table) {
        let pre = (((m as i32 * slice_qp.clamp(0, 51)) >> 4) + n as i32).clamp(1, 126);
        *context = if pre <= 63 { (63 - pre) * 2 } else { (pre - 64) * 2 + 1 } as u8;
    }
    Ok(contexts)
}

impl<'a> CabacEngine<'a> {
    /// Begins the macroblocks of a slice.
    pub fn new(data: &'a [u8], byte_pos: usize, slice_qp: i32, kind: SliceKind, cabac_init_idc: u32) -> R<Self> {
        let contexts = initial_contexts(slice_qp, kind, cabac_init_idc)?;
        Ok(CabacEngine { registers: Registers::start(data, byte_pos)?, contexts })
    }

    #[inline(always)]
    fn decode_bin(&mut self, ctx: usize) -> u32 {
        self.registers.decision(&mut self.contexts, ctx) as u32
    }

    #[inline(always)]
    fn decode_bypass(&mut self) -> u32 {
        self.registers.bypass() as u32
    }

    /// Whether the slice ends here (end_of_slice_flag), or whether an Intra
    /// macroblock type is I_PCM.
    pub fn decode_terminate(&mut self) -> bool {
        self.registers.terminate()
    }
}

/// The macroblock on the left, or above, if it belongs to the same slice.
fn nb<'d>(dec: &'d Decoder, mb_addr: usize, dx: i32, dy: i32) -> Option<&'d MbInfo> {
    let mb = if dec.mbaff {
        dec.neighbour_info(mb_addr, dx, dy)?.0
    } else {
        &dec.pic.mbs[dec.neighbour(mb_addr, dx, dy)?]
    };
    (mb.slice_id == dec.slice_id).then_some(mb)
}

// ---------------------------------------------------------------------
// Residual blocks
// ---------------------------------------------------------------------

/// The levels of a residual_block_cabac (§7.3.5.3.3) whose coded_block_flag is
/// 1. `CAT` is ctxBlockCat (Table 9-42). Returns how many levels there are, and
/// whether one of them is behind the first position of the block.
fn levels<const CAT: usize, const N: usize>(eng: &mut CabacEngine, block: &mut Block<N>, field: bool) -> (u8, bool) {
    if field {
        read_levels::<CAT, N, true>(eng, block)
    } else {
        read_levels::<CAT, N, false>(eng, block)
    }
}

fn read_levels<const CAT: usize, const N: usize, const FIELD: bool>(
    eng: &mut CabacEngine, block: &mut Block<N>,
) -> (u8, bool) {
    let (sig_base, last_base, sig8) = if FIELD {
        (FIELD_SIG_BASE[CAT], FIELD_LAST_BASE[CAT], &FIELD_SIG_8X8)
    } else {
        (SIG_BASE[CAT], LAST_BASE[CAT], &SIG_8X8)
    };
    let count = [16, 15, 16, 4, 15, 64][CAT];
    // The first position of a block without its DC level is 1.
    let first = if CAT == 1 || CAT == 4 { 1 } else { 0 };
    let (mut r, contexts) = (eng.registers, &mut eng.contexts);

    // Bit p of `significant` is set if there is a level at the position p.
    let mut significant = 0u64;
    let mut p = 0;
    loop {
        if p == count - 1 {
            significant |= 1 << p;
            break;
        }
        let (sig, last) = if CAT == 5 { (sig8[p] as usize, LAST_8X8[p] as usize) } else { (p, p) };
        if r.decision(contexts, sig_base + sig) {
            significant |= 1 << p;
            if r.decision(contexts, last_base + last) {
                break;
            }
        }
        p += 1;
    }
    let is_behind = significant > 1 || first > 0;

    // The levels follow from the last one to the first (§9.3.3.1.3). `one`
    // counts those of 1 as long as there is no larger one, and `more` the
    // larger ones. (A chroma DC block has too few levels for its own limits.)
    let (mut one, mut more, mut total) = (1, 0, 0);
    while significant != 0 {
        let p = 63 - significant.leading_zeros() as usize;
        significant ^= 1 << p;
        let mut level = 1;
        if r.decision(contexts, ABS_BASE[CAT] + one) {
            level = 2;
            let ctx = ABS_BASE[CAT] + 5 + more;
            while level < 15 && r.decision(contexts, ctx) {
                level += 1;
            }
            if level == 15 {
                level += suffix(&mut r);
            }
            one = 0;
            more = 4.min(more + 1);
        } else if one > 0 {
            one = 4.min(one + 1);
        }
        let sign = -(r.bypass() as i32);
        block.put_scanned(FIELD, first + p, (level ^ sign) - sign);
        total += 1;
    }
    eng.registers = r;
    (total, is_behind)
}

/// The Exp-Golomb part of coeff_abs_level_minus1 (§9.3.2.3). It ends where no
/// stream within the standard goes on, and `Block` refuses such a level.
#[cold]
fn suffix(r: &mut Registers) -> i32 {
    let (mut value, mut k) = (0, 0);
    while k <= 20 && r.bypass() {
        value += 1 << k;
        k += 1;
    }
    for k in (0..k).rev() {
        value += (r.bypass() as i32) << k;
    }
    value
}

/// How many levels the blocks on the left and above have, for one component:
/// row and column 0 are those of the neighbouring macroblocks, and the others
/// are filled in while the macroblock is read.
pub struct Grid<const W: usize>([[u8; W]; W]);

impl<const W: usize> Grid<W> {
    /// `of` returns the count of a block of a macroblock. `missing` stands for
    /// each block of a macroblock that is not available (§9.3.3.1.1.9).
    fn new(left: Option<&MbInfo>, top: Option<&MbInfo>, missing: u8, of: impl Fn(&MbInfo, usize, usize) -> u8) -> Self {
        let mut counts = [[0; W]; W];
        for i in 1..W {
            counts[i][0] = left.map_or(missing, |mb| of(mb, W - 2, i - 1));
            counts[0][i] = top.map_or(missing, |mb| of(mb, i - 1, W - 2));
        }
        Grid(counts)
    }

    /// For a mixed pair boundary each left row can select a different
    /// macroblock or a different row within it (§6.4.12.2).
    fn neighbouring(
        dec: &Decoder, addr: usize, left: Option<&MbInfo>, top: Option<&MbInfo>, missing: u8,
        of: impl Fn(&MbInfo, usize, usize) -> u8,
    ) -> Self {
        if !dec.mbaff { return Self::new(left, top, missing, of); }
        let mut counts = [[0; W]; W];
        let span = 16 / (W - 1);
        for i in 1..W {
            let coord = ((i - 1) * span) as i32;
            let count = |x, y| {
                dec.neighbour_info(addr, x, y)
                    .filter(|(mb, ..)| mb.slice_id == dec.slice_id)
                    .map_or(missing, |(mb, x, y, _)| of(mb, x / span, y / span))
            };
            counts[i][0] = count(-1, coord);
            counts[0][i] = count(coord, -1);
        }
        Grid(counts)
    }

    /// The context increment of coded_block_flag for the block in column x and
    /// row y.
    #[inline(always)]
    pub fn increment(&self, x: usize, y: usize) -> usize {
        (self.0[y + 1][x] > 0) as usize + 2 * (self.0[y][x + 1] > 0) as usize
    }

    /// Notes whether the block in column x and row y has levels.
    pub fn set(&mut self, x: usize, y: usize, has_levels: bool) {
        self.0[y + 1][x + 1] = has_levels as u8;
    }
}

// ---------------------------------------------------------------------
// mb_type decoding (I-slice)
// ---------------------------------------------------------------------
enum MbTypeI {
    I4x4,
    Pcm,
    I16 { mode: i32, chroma_cbp: i32, luma_cbp: i32 },
    /// Inter macroblock of a P or B slice.
    Inter,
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
    if eng.decode_terminate() {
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

/// mb_type of an intra macroblock inside a P or B slice: the I-slice
/// binarization as a suffix, without neighbour-dependent contexts
/// (9.3.2.5). `base` is 17 in P slices and 32 in B slices.
fn decode_intra_mb_type_pb(eng: &mut CabacEngine, base: usize) -> MbTypeI {
    if eng.decode_bin(base) == 0 {
        return MbTypeI::I4x4;
    }
    if eng.decode_terminate() {
        return MbTypeI::Pcm;
    }
    let luma = eng.decode_bin(base + 1) as i32;
    let chroma_part: i32 = if eng.decode_bin(base + 2) == 0 {
        0
    } else if eng.decode_bin(base + 2) == 0 {
        1
    } else {
        2
    };
    let mode = ((eng.decode_bin(base + 3) as i32) << 1) | (eng.decode_bin(base + 3) as i32);
    MbTypeI::I16 { mode, chroma_cbp: chroma_part, luma_cbp: if luma == 1 { 15 } else { 0 } }
}

/// mb_type in a P slice (Table 9-37(a)).
fn decode_mb_type_p(eng: &mut CabacEngine) -> (MbTypeI, Option<InterMb>) {
    if eng.decode_bin(CTX_MB_TYPE_P) == 0 {
        let t = if eng.decode_bin(CTX_MB_TYPE_P + 1) == 0 {
            // 0 = P_L0_16x16, 3 = P_8x8
            3 * eng.decode_bin(CTX_MB_TYPE_P + 2)
        } else {
            // 1 = P_L0_L0_16x8, 2 = P_L0_L0_8x16
            2 - eng.decode_bin(CTX_MB_TYPE_P + 3)
        };
        (MbTypeI::Inter, Some(InterMb::from_p_type(t)))
    } else {
        (decode_intra_mb_type_pb(eng, CTX_MB_TYPE_P + 3), None)
    }
}

/// mb_type in a B slice (Table 9-37(b)).
fn decode_mb_type_b(dec: &Decoder, eng: &mut CabacEngine, mb_addr: usize) -> (MbTypeI, Option<InterMb>) {
    // ctxIdxInc counts the neighbours that are available and are neither
    // B_Skip nor B_Direct_16x16.
    let a = matches!(nb(dec, mb_addr, -1, 0), Some(m) if !m.direct16) as usize;
    let b = matches!(nb(dec, mb_addr, 0, -1), Some(m) if !m.direct16) as usize;
    let t: u32;
    if eng.decode_bin(CTX_MB_TYPE_B + a + b) == 0 {
        t = 0;
    } else if eng.decode_bin(CTX_MB_TYPE_B + 3) == 0 {
        t = 1 + eng.decode_bin(CTX_MB_TYPE_B + 5);
    } else {
        let mut bits = eng.decode_bin(CTX_MB_TYPE_B + 4) << 3;
        bits |= eng.decode_bin(CTX_MB_TYPE_B + 5) << 2;
        bits |= eng.decode_bin(CTX_MB_TYPE_B + 5) << 1;
        bits |= eng.decode_bin(CTX_MB_TYPE_B + 5);
        if bits < 8 {
            t = bits + 3;
        } else if bits == 13 {
            return (decode_intra_mb_type_pb(eng, CTX_MB_TYPE_B + 5), None);
        } else if bits == 14 {
            t = 11;
        } else if bits == 15 {
            t = 22;
        } else {
            bits = (bits << 1) | eng.decode_bin(CTX_MB_TYPE_B + 5);
            t = bits - 4;
        }
    }
    (MbTypeI::Inter, Some(InterMb::from_b_type(t)))
}

/// CABAC reader for the prediction syntax of one inter macroblock.
struct CabacPred<'d, 'e, 'a> {
    dec: &'d Decoder,
    eng: &'e mut CabacEngine<'a>,
    mb_addr: usize,
}

/// The sample just outside the current partition, in luma sample units.
fn partition_neighbour(dec: &Decoder, addr: usize, x: i32, y: i32) -> Option<(&MbInfo, usize, usize, bool)> {
    let (m, x, y, field) = dec.neighbour_info(addr, (4 * x).max(-1), (4 * y).max(-1))?;
    (m.slice_id == dec.slice_id).then_some((m, x, y, field))
}

/// ref_idx context term of the neighbouring partition covering the
/// 4x4 block (x, y) (9.3.3.1.1.6): 1 when it refers to a reference
/// index above 0 and is not predicted in direct mode.
fn ref_term(dec: &Decoder, mb_addr: usize, list: usize, x: i32, y: i32, cur: &[[i8; 16]; 2]) -> usize {
    if x >= 0 && y >= 0 {
        return (cur[list][(y * 4 + x) as usize] > 0) as usize;
    }
    if dec.mbaff {
        let Some((m, x, y, field)) = partition_neighbour(dec, mb_addr, x, y) else { return 0 };
        let q = y / 8 * 2 + x / 8;
        let zero = (field && !dec.field_mb) as i8; // (9-12) and (9-13)
        return (m.ref_idx[list][q] > zero && !m.direct[q] && !m.skip) as usize;
    }
    let m = match nb(dec, mb_addr, if x < 0 { -1 } else { 0 }, if y < 0 { -1 } else { 0 }) {
        Some(m) => m,
        None => return 0,
    };
    let q = if x < 0 { (y as usize / 2) * 2 + 1 } else { 2 + x as usize / 2 };
    (m.ref_idx[list][q] > 0 && !m.direct[q] && !m.skip) as usize
}

/// Absolute mvd component of the neighbouring partition covering the 4x4 block
/// (x, y) (9.3.3.1.1.7); 0 when it is not available or does not use the list.
fn mvd_term(
    dec: &Decoder,
    mb_addr: usize,
    list: usize,
    comp: usize,
    x: i32,
    y: i32,
    cur: &[[[u8; 2]; 16]; 2],
) -> u32 {
    if x >= 0 && y >= 0 {
        return cur[list][(y * 4 + x) as usize][comp] as u32;
    }
    if dec.mbaff {
        let Some((m, x, y, field)) = partition_neighbour(dec, mb_addr, x, y) else { return 0 };
        let v = m.mvd[list][y / 4 * 4 + x / 4][comp] as u32;
        // The vertical difference is measured in the current MB's lines.
        return if comp == 0 || field == dec.field_mb { v } else if field { v * 2 } else { v / 2 };
    }
    match nb(dec, mb_addr, if x < 0 { -1 } else { 0 }, if y < 0 { -1 } else { 0 }) {
        Some(m) => {
            let i = if x < 0 { y as usize * 4 + 3 } else { 12 + x as usize };
            m.mvd[list][i][comp] as u32
        }
        None => 0,
    }
}

impl<'d, 'e, 'a> PredSyntax for CabacPred<'d, 'e, 'a> {
    fn sub_mb_type(&mut self) -> R<u32> {
        let eng = &mut *self.eng;
        if self.dec.slice_kind != SliceKind::B {
            // Table 9-38(a)
            if eng.decode_bin(CTX_SUB_TYPE_P) == 1 {
                return Ok(0);
            }
            if eng.decode_bin(CTX_SUB_TYPE_P + 1) == 0 {
                return Ok(1);
            }
            return Ok(if eng.decode_bin(CTX_SUB_TYPE_P + 2) == 1 { 2 } else { 3 });
        }
        // Table 9-38(b)
        if eng.decode_bin(CTX_SUB_TYPE_B) == 0 {
            return Ok(0);
        }
        if eng.decode_bin(CTX_SUB_TYPE_B + 1) == 0 {
            return Ok(1 + eng.decode_bin(CTX_SUB_TYPE_B + 3));
        }
        let mut t = 3;
        if eng.decode_bin(CTX_SUB_TYPE_B + 2) == 1 {
            if eng.decode_bin(CTX_SUB_TYPE_B + 3) == 1 {
                return Ok(11 + eng.decode_bin(CTX_SUB_TYPE_B + 3));
            }
            t += 4;
        }
        t += 2 * eng.decode_bin(CTX_SUB_TYPE_B + 3);
        t += eng.decode_bin(CTX_SUB_TYPE_B + 3);
        Ok(t)
    }

    fn ref_idx(&mut self, list: usize, x: usize, y: usize, cur: &[[i8; 16]; 2]) -> R<u32> {
        let (x, y) = (x as i32, y as i32);
        let term = |x, y| ref_term(self.dec, self.mb_addr, list, x, y, cur);
        let mut ctx = term(x - 1, y) + 2 * term(x, y - 1);
        let mut v = 0u32;
        while self.eng.decode_bin(CTX_REF_IDX + ctx) == 1 {
            v += 1;
            ctx = (ctx >> 2) + 4;
            if v >= 32 {
                return Err(corrupt("invalid_bitstream", "ref_idx out of range"));
            }
        }
        Ok(v)
    }

    fn mvd(&mut self, list: usize, comp: usize, x: usize, y: usize, cur: &[[[u8; 2]; 16]; 2]) -> R<i32> {
        let (x, y) = (x as i32, y as i32);
        let term = |x: i32, y: i32| mvd_term(self.dec, self.mb_addr, list, comp, x, y, cur);
        let sum = term(x - 1, y) + term(x, y - 1);
        let inc = if sum < 3 { 0 } else if sum <= 32 { 1 } else { 2 };
        let base = if comp == 0 { CTX_MVD_X } else { CTX_MVD_Y };
        let eng = &mut *self.eng;
        // UEG3 with uCoff 9 and a sign (9.3.2.3).
        if eng.decode_bin(base + inc) == 0 {
            return Ok(0);
        }
        let mut v = 1i32;
        let mut ctx = base + 3;
        while v < 9 && eng.decode_bin(ctx) == 1 {
            if v < 4 {
                ctx += 1;
            }
            v += 1;
        }
        if v >= 9 {
            let mut k = 3u32;
            while eng.decode_bypass() == 1 {
                v += 1 << k;
                k += 1;
                if k > 24 {
                    return Err(corrupt("invalid_bitstream", "motion vector difference out of range"));
                }
            }
            while k > 0 {
                k -= 1;
                v += (eng.decode_bypass() as i32) << k;
            }
        }
        Ok(if eng.decode_bypass() == 1 { -v } else { v })
    }
}

/// MBAFF uses the inferred pair mode until mb_field_decoding_flag is read.
pub(super) fn decode_skip_pair(eng: &mut CabacEngine, b_slice: bool, increment: usize) -> bool {
    let base = if b_slice { CTX_SKIP_B } else { CTX_SKIP_P };
    eng.decode_bin(base + increment) == 1
}

/// Each available field-coded neighbour adds one (9-8).
pub fn decode_field_flag(eng: &mut CabacEngine, left: bool, above: bool) -> bool {
    eng.decode_bin(70 + left as usize + above as usize) == 1
}

/// mb_skip_flag of a P or B slice macroblock (9.3.3.1.1.1).
pub fn decode_skip_flag(dec: &Decoder, eng: &mut CabacEngine, mb_addr: usize) -> bool {
    let a = matches!(nb(dec, mb_addr, -1, 0), Some(m) if !m.skip) as usize;
    let b = matches!(nb(dec, mb_addr, 0, -1), Some(m) if !m.skip) as usize;
    decode_skip_pair(eng, dec.slice_kind == SliceKind::B, a + b)
}

/// An I_PCM macroblock (§7.3.5): its samples begin at the next whole byte, and
/// the arithmetic decoder starts anew behind them.
fn read_pcm(dec: &mut Decoder, eng: &mut CabacEngine, mb_addr: usize) -> R<()> {
    let begin = eng.registers.bit_pos().div_ceil(8);
    let data = eng.registers.data;
    let Some(samples) = data.get(begin..begin + 384) else {
        return Err(corrupt("invalid_bitstream", "truncated PCM data"));
    };
    // mb_qp_delta is not coded, so QP_Y stays at its predicted value (§7.4.5).
    let qp = crate::h264::qp_pred(dec, mb_addr);
    crate::h264::store_pcm(dec, mb_addr, samples, qp);
    eng.registers = Registers::start(data, begin + 384)?;
    Ok(())
}

/// prev_intra_pred_mode_flag and rem_intra_pred_mode: three bins at ctxIdx 69,
/// the lowest one first.
fn decode_rem_mode(eng: &mut CabacEngine) -> Option<u8> {
    if eng.decode_bin(CTX_PREV_INTRA) == 1 {
        return None;
    }
    Some((0..3).map(|bit| (eng.decode_bin(CTX_PREV_INTRA + 1) as u8) << bit).sum())
}

fn neighbour_chroma_cbp(m: Option<&MbInfo>) -> Option<i32> {
    m.map(|mi| ((mi.cbp >> 4) & 3) as i32)
}

// ---------------------------------------------------------------------
// Main entry point
// ---------------------------------------------------------------------
pub fn decode_mb_cabac(dec: &mut Decoder, eng: &mut CabacEngine, mb_addr: usize, coeffs: &mut Coefficients) -> R<()> {
    let (mbt, mut inter_mb) = match dec.slice_kind {
        SliceKind::I => (decode_mb_type(dec, eng, mb_addr)?, None),
        SliceKind::P => decode_mb_type_p(eng),
        SliceKind::B => decode_mb_type_b(dec, eng, mb_addr),
    };
    let is_inter = inter_mb.is_some();

    if let MbTypeI::Pcm = mbt {
        return read_pcm(dec, eng, mb_addr);
    }

    let is_i16 = matches!(mbt, MbTypeI::I16 { .. });

    // Inter macroblock: prediction syntax first (7.3.5.1 / 7.3.5.2).
    let mut mvd_abs = [[[0u8; 2]; 16]; 2];
    if let Some(im) = inter_mb.as_mut() {
        if !im.direct16 {
            let mut syn = CabacPred { dec: &*dec, eng: &mut *eng, mb_addr };
            mvd_abs = crate::h264::inter::parse_pred(dec, im, false, &mut syn)?;
        }
    }

    let mut use_8x8 = false;
    if !is_i16 && !is_inter && dec.pps.transform_8x8_mode_flag {
        let a = match nb(dec, mb_addr, -1, 0) { Some(m) => m.use_8x8 as i32, None => 0 };
        let b = match nb(dec, mb_addr, 0, -1) { Some(m) => m.use_8x8 as i32, None => 0 };
        let bit = eng.decode_bin(CTX_TRANSFORM8X8 + (a + b) as usize);
        use_8x8 = bit == 1;
    }

    let intra4_modes = if is_i16 || is_inter {
        [0; 16]
    } else {
        crate::h264::pred::intra_modes(dec, mb_addr, use_8x8, || Ok(decode_rem_mode(eng)))?
    };
    let intra16_mode = if let MbTypeI::I16 { mode, .. } = mbt { mode } else { 0 };

    // intra_chroma_pred_mode
    let chroma_mode = if is_inter {
        0
    } else {
        let a_cm = match nb(dec, mb_addr, -1, 0) { Some(m) => (m.chroma_mode != 0) as i32, None => 0 };
        let b_cm = match nb(dec, mb_addr, 0, -1) { Some(m) => (m.chroma_mode != 0) as i32, None => 0 };
        let bin0 = eng.decode_bin(CTX_CHROMA_MODE0 + (a_cm + b_cm) as usize);
        if bin0 == 0 {
            0
        } else {
            let b1 = eng.decode_bin(CTX_CHROMA_MODE_CONT);
            if b1 == 0 {
                1
            } else {
                let b2 = eng.decode_bin(CTX_CHROMA_MODE_CONT);
                if b2 == 0 { 2 } else { 3 }
            }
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
            } else if dec.mbaff {
                partition_neighbour(dec, mb_addr, -1, (q / 2 * 2) as i32)
                    .is_some_and(|(m, x, y, _)| (m.cbp >> (y / 8 * 2 + x / 8)) & 1 == 0)
            } else {
                match nb(dec, mb_addr, -1, 0) {
                    Some(m) => ((m.cbp >> ((q / 2) * 2 + 1)) & 1) == 0,
                    None => false,
                }
            };
            let b_term = if q >= 2 {
                ((cbp_bits >> (q - 2)) & 1) == 0
            } else if dec.mbaff {
                partition_neighbour(dec, mb_addr, (q % 2 * 2) as i32, -1)
                    .is_some_and(|(m, x, y, _)| (m.cbp >> (y / 8 * 2 + x / 8)) & 1 == 0)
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

    // transform_size_8x8_flag of an inter macroblock follows the coded
    // block pattern (7.3.5).
    if let Some(im) = inter_mb.as_ref() {
        if luma_cbp != 0
            && dec.pps.transform_8x8_mode_flag
            && im.allows_8x8_transform(dec.sps.direct_8x8_inference_flag)
        {
            let a = match nb(dec, mb_addr, -1, 0) { Some(m) => m.use_8x8 as i32, None => 0 };
            let b = match nb(dec, mb_addr, 0, -1) { Some(m) => m.use_8x8 as i32, None => 0 };
            use_8x8 = eng.decode_bin(CTX_TRANSFORM8X8 + (a + b) as usize) == 1;
        }
    }

    // mb_qp_delta
    let mut qp = crate::h264::qp_pred(dec, mb_addr);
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

    // residual(): the levels of each block go straight to its coefficients.
    let mut info = MbInfo { mvd: mvd_abs, ..Default::default() };
    if cbp != 0 || is_i16 {
        let (left, top) = (nb(dec, mb_addr, -1, 0), nb(dec, mb_addr, 0, -1));
        // coded_block_flag of a block that is not available counts as 1 for an
        // intra macroblock and as 0 for an inter macroblock (§9.3.3.1.1.9).
        let missing = !is_inter as u8;
        let (scale, quantiser) = (&dec.scale, dec.quantiser(is_inter, qp));

        if is_i16 {
            let count = |mb: Option<&MbInfo>| mb.map_or(missing, |mb| mb.tc_luma_dc);
            let increment = (count(left) > 0) as usize + 2 * (count(top) > 0) as usize;
            if eng.decode_bin(CBF_BASE[0] + increment) == 1 {
                coeffs.luma_dc(scale, quantiser, |block| {
                    info.tc_luma_dc = levels::<0, 16>(eng, block, dec.field_mb).0;
                    Ok(())
                })?;
            }
        }
        let mut grid = Grid::<5>::neighbouring(dec, mb_addr, left, top, missing, |mb, x, y| mb.tc_luma[y * 4 + x]);
        for q in (0..4).filter(|q| luma_cbp >> q & 1 != 0) {
            let (x0, y0) = (q % 2 * 2, q / 2 * 2);
            if use_8x8 {
                // An 8x8 block has no coded_block_flag, and counts for its
                // neighbours as four blocks that have one of 1.
                let mut block = coeffs.luma8(q, scale, quantiser);
                let (total, ac) = levels::<5, 64>(eng, &mut block, dec.field_mb);
                block.finish()?;
                coeffs.use_luma(4 * q, ac);
                for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    grid.0[y0 + y + 1][x0 + x + 1] = total;
                }
                continue;
            }
            for s in 0..4 {
                let (x, y) = (x0 + s % 2, y0 + s / 2);
                let flag = CBF_BASE[if is_i16 { 1 } else { 2 }] + grid.increment(x, y);
                if eng.decode_bin(flag) == 1 {
                    let mut block = coeffs.luma4(4 * q + s, scale, quantiser);
                    let (total, ac) =
                        if is_i16 { levels::<1, 16>(eng, &mut block, dec.field_mb) } else { levels::<2, 16>(eng, &mut block, dec.field_mb) };
                    block.finish()?;
                    coeffs.use_luma(4 * q + s, ac);
                    grid.0[y + 1][x + 1] = total;
                }
            }
        }
        for y in 0..4 {
            info.tc_luma[4 * y..4 * y + 4].copy_from_slice(&grid.0[y + 1][1..]);
        }

        if chroma_cbp > 0 {
            for c in 0..2 {
                let count = |mb: Option<&MbInfo>| mb.map_or(missing, |mb| mb.tc_chroma_dc[c]);
                let increment = (count(left) > 0) as usize + 2 * (count(top) > 0) as usize;
                if eng.decode_bin(CBF_BASE[3] + increment) == 1 {
                    coeffs.chroma_dc(c, scale, quantiser, |block| {
                        info.tc_chroma_dc[c] = levels::<3, 4>(eng, block, dec.field_mb).0;
                        Ok(())
                    })?;
                }
            }
        }
        if chroma_cbp > 1 {
            for c in 0..2 {
                let mut grid = Grid::<3>::neighbouring(dec, mb_addr, left, top, missing, |mb, x, y| mb.tc_chroma[4 * c + 2 * y + x]);
                for b in 0..4 {
                    let (x, y) = (b % 2, b / 2);
                    if eng.decode_bin(CBF_BASE[4] + grid.increment(x, y)) == 1 {
                        let mut block = coeffs.chroma(c, b, scale, quantiser);
                        let (total, _) = levels::<4, 16>(eng, &mut block, dec.field_mb);
                        block.finish()?;
                        coeffs.use_chroma(c, b);
                        grid.0[y + 1][x + 1] = total;
                        info.tc_chroma[4 * c + b] = total;
                    }
                }
            }
        }
    }

    dec.pic.mbs[mb_addr] = MbInfo {
        present: !is_inter,
        slice_id: dec.slice_id,
        kind: match mbt {
            _ if is_inter => MbKind::Inter,
            _ if is_i16 => MbKind::I16,
            _ => MbKind::INxN,
        },
        direct16: inter_mb.as_ref().is_some_and(|im| im.direct16),
        qp,
        cbp: cbp as u32,
        use_8x8,
        intra4_modes,
        intra16_mode: intra16_mode as u8,
        chroma_mode: chroma_mode as u8,
        ..info
    };
    if let Some(im) = inter_mb.as_ref() {
        // The motion of the macroblock follows from its syntax and from
        // its neighbours; it becomes visible to them once derived.
        crate::h264::inter::derive_motion(dec, mb_addr, im)?;
        dec.pic.mbs[mb_addr].present = true;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::h264::tables;
    use crate::h264::transform::LevelScale;
    use crate::h264::ScalingLists;

    /// The arithmetic decoder written out one bit at a time, exactly as in
    /// 9.3.3.2. The one above must return the same bins and consume the same
    /// number of bits.
    struct BitSerialEngine<'a> {
        data: &'a [u8],
        bit_pos: usize,
        range: u32,
        offset: u32,
        /// pStateIdx and valMPS
        contexts: [(u8, u8); 460],
    }

    impl<'a> BitSerialEngine<'a> {
        fn new(data: &'a [u8], byte_pos: usize, contexts: &Contexts) -> Self {
            let contexts = std::array::from_fn(|i| (contexts[i] / 2, contexts[i] % 2));
            let mut e = BitSerialEngine { data, bit_pos: byte_pos * 8, range: 510, offset: 0, contexts };
            for _ in 0..9 {
                e.offset = e.offset << 1 | e.next_bit();
            }
            e
        }

        fn next_bit(&mut self) -> u32 {
            let bit = self.data.get(self.bit_pos / 8).map_or(0, |byte| byte >> (7 - self.bit_pos % 8) & 1);
            self.bit_pos += 1;
            bit as u32
        }

        fn renormalise(&mut self) {
            while self.range < 256 {
                self.range <<= 1;
                self.offset = self.offset << 1 | self.next_bit();
            }
        }

        fn decode_bin(&mut self, ctx: usize) -> u32 {
            let (state, mps) = self.contexts[ctx];
            let lps = RANGE_TAB_LPS[state as usize][(self.range >> 6 & 3) as usize] as u32;
            self.range -= lps;
            let is_lps = self.offset >= self.range;
            if is_lps {
                self.offset -= self.range;
                self.range = lps;
                let mps = if state == 0 { 1 - mps } else { mps };
                self.contexts[ctx] = (TRANS_IDX_LPS[state as usize], mps);
            } else {
                self.contexts[ctx].0 = TRANS_IDX_MPS[state as usize];
            }
            self.renormalise();
            if is_lps { 1 - mps as u32 } else { mps as u32 }
        }

        fn decode_bypass(&mut self) -> u32 {
            self.offset = self.offset << 1 | self.next_bit();
            let bin = self.offset >= self.range;
            if bin {
                self.offset -= self.range;
            }
            bin as u32
        }

        fn decode_terminate(&mut self) -> bool {
            self.range -= 2;
            let bin = self.offset >= self.range;
            if !bin {
                self.renormalise();
            }
            bin
        }

        /// The levels of a residual block by their positions, as §7.3.5.3.3 and
        /// §9.3.3.1.3 describe them.
        fn levels(&mut self, cat: usize, field: bool) -> Vec<(usize, i32)> {
            let (base, last_base) = if field {
                if cat == 5 { (436, 451) } else { (SIG_BASE[cat] + 172, LAST_BASE[cat] + 172) }
            } else { (SIG_BASE[cat], LAST_BASE[cat]) };
            let count = [16, 15, 16, 4, 15, 64][cat];
            let mut positions = Vec::new();
            for i in 0..count {
                let (sig, last) = match cat {
                    3 => (i.min(2), i.min(2)),
                    5 if i < 63 && field => (FIELD_SIG_8X8[i] as usize, LAST_8X8[i] as usize),
                    5 if i < 63 => (SIG_8X8[i] as usize, LAST_8X8[i] as usize),
                    _ => (i, i),
                };
                if i == count - 1 || self.decode_bin(base + sig) == 1 {
                    positions.push(i);
                    if i < count - 1 && self.decode_bin(last_base + last) == 1 {
                        break;
                    }
                }
            }
            let (mut equal, mut greater) = (0, 0);
            let mut out = Vec::new();
            for &i in positions.iter().rev() {
                let first = if greater > 0 { 0 } else { 4.min(1 + equal) };
                let other = 5 + (if cat == 3 { 3 } else { 4 }).min(greater);
                let mut minus1 = 0;
                while minus1 < 14 && self.decode_bin(ABS_BASE[cat] + if minus1 == 0 { first } else { other }) == 1 {
                    minus1 += 1;
                }
                if minus1 == 14 {
                    let mut k = 0;
                    while k <= 20 && self.decode_bypass() == 1 {
                        minus1 += 1 << k;
                        k += 1;
                    }
                    while k > 0 {
                        k -= 1;
                        minus1 += (self.decode_bypass() as i32) << k;
                    }
                }
                if minus1 == 0 {
                    equal += 1;
                } else {
                    greater += 1;
                }
                let level = minus1 + 1;
                out.push((i, if self.decode_bypass() == 1 { -level } else { level }));
            }
            out
        }
    }

    fn next(seed: &mut u64) -> u64 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        *seed
    }

    /// Random bytes, or bytes that are mostly zero or mostly one: these reach
    /// long runs of more probable symbols and long prefixes of bypass bins.
    fn bytes(seed: &mut u64, kind: usize) -> Vec<u8> {
        let mut data = vec![0; next(seed) as usize % 600];
        for b in data.iter_mut() {
            let random = next(seed) as u8;
            *b = match kind % 4 {
                0 | 1 => random,
                2 => if next(seed) % 8 == 0 { random } else { 0x00 },
                _ => if next(seed) % 8 == 0 { random } else { 0xff },
            };
        }
        data
    }

    fn assert_same(fast: &CabacEngine, slow: &BitSerialEngine, what: &str) {
        let r = &fast.registers;
        assert_eq!((r.bit_pos(), r.range, (r.low >> r.avail) as u32), (slow.bit_pos, slow.range, slow.offset), "{what}");
    }

    /// The engine that reads bits ahead returns the same bins, leaves the same
    /// context variables and consumes the same number of bits as the decoder of
    /// 9.3.3.2, for any mix of decisions, bypass bins and terminate bins up to
    /// one of 1, also past the end of the data. It refuses exactly the starts
    /// that the standard forbids.
    #[test]
    fn engine_matches_the_bit_serial_decoder() {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let (mut refused, mut steps) = (0, 0);
        for round in 0..3000 {
            let data = bytes(&mut seed, round);
            let start = next(&mut seed) as usize % data.len().clamp(1, 4);
            let qp = (next(&mut seed) % 52) as i32;
            let kind = [SliceKind::I, SliceKind::P, SliceKind::B][round % 3];
            let serial = BitSerialEngine::new(&data, start, &[0; 512]);
            let Ok(mut fast) = CabacEngine::new(&data, start, qp, kind, (round % 3) as u32) else {
                assert!(serial.offset >= 510);
                refused += 1;
                continue;
            };
            assert!(serial.offset < 510);
            let mut slow = BitSerialEngine::new(&data, start, &fast.contexts);
            for step in 0..data.len() * 12 + 200 {
                let r = next(&mut seed);
                let ctx = (r >> 8) as usize % 460;
                let what = format!("round {round}, step {step}");
                match r % 64 {
                    0..=43 => assert_eq!(fast.decode_bin(ctx), slow.decode_bin(ctx), "{what}"),
                    44..=62 => assert_eq!(fast.decode_bypass(), slow.decode_bypass(), "{what}"),
                    _ => {
                        let end = fast.decode_terminate();
                        assert_eq!(end, slow.decode_terminate(), "{what}");
                        if end {
                            break;
                        }
                    }
                }
                assert_same(&fast, &slow, &what);
                steps += 1;
            }
            let contexts = std::array::from_fn(|i| (fast.contexts[i] / 2, fast.contexts[i] % 2));
            assert!(contexts == slow.contexts);
        }
        assert!(refused > 100 && steps > 100_000, "{refused} {steps}");
    }

    #[test]
    fn field_flag_context_depends_on_both_pairs() {
        let bytes = [0u8; 4];
        for (left, above, expected) in [(false, false, 70), (false, true, 71), (true, false, 71), (true, true, 72)] {
            let mut engine = CabacEngine::new(&bytes, 0, 26, SliceKind::I, 0).unwrap();
            let mut serial = BitSerialEngine::new(&bytes, 0, &engine.contexts);
            assert_eq!(decode_field_flag(&mut engine, left, above), serial.decode_bin(expected) == 1);
            assert_same(&engine, &serial, "mb_field_decoding_flag");
            let c = engine.contexts[expected];
            assert_eq!((c / 2, c % 2), serial.contexts[expected]);
        }
    }

    /// Each category of residual block gives the levels that the plain
    /// description gives, at their places, and leaves the decoder where it does.
    #[test]
    fn residual_blocks_match_the_description() {
        let scale = LevelScale::new(&ScalingLists { l4: [[16; 16]; 6], l8: [[16; 64]; 6] });
        let quantiser = crate::h264::transform::Quantiser { inter: false, qp: [24; 3] };
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let (mut blocks, mut large) = ([0; 6], 0);
        for round in 0..12000 {
            let field = round >= 6000;
            let data = bytes(&mut seed, round / 6);
            let kind = [SliceKind::I, SliceKind::P][round % 2];
            let Ok(mut fast) = CabacEngine::new(&data, 0, (round % 52) as i32, kind, 0) else { continue };
            let mut slow = BitSerialEngine::new(&data, 0, &fast.contexts);
            for _ in 0..8 {
                let cat = round % 6;
                let mut coeffs = Coefficients::new();
                let (got, first) = match cat {
                    // The scaling of the DC blocks is tested where it is done.
                    0 | 3 => {
                        let mut got = (0, false);
                        let read = if cat == 0 {
                            coeffs.luma_dc(&scale, quantiser, |b| Ok(got = levels::<0, 16>(&mut fast, b, field)))
                        } else {
                            coeffs.chroma_dc(0, &scale, quantiser, |b| Ok(got = levels::<3, 4>(&mut fast, b, field)))
                        };
                        let _ = read;
                        (got, 0)
                    }
                    1 => (levels::<1, 16>(&mut fast, &mut coeffs.luma4(3, &scale, quantiser), field), 1),
                    2 => (levels::<2, 16>(&mut fast, &mut coeffs.luma4(3, &scale, quantiser), field), 0),
                    4 => (levels::<4, 16>(&mut fast, &mut coeffs.chroma(1, 2, &scale, quantiser), field), 1),
                    _ => (levels::<5, 64>(&mut fast, &mut coeffs.luma8(2, &scale, quantiser), field), 0),
                };
                let want = slow.levels(cat, field);
                let what = format!("round {round}, category {cat}");
                assert_same(&fast, &slow, &what);
                assert_eq!(got, (want.len() as u8, want.iter().any(|&(i, _)| first + i > 0)), "{what}");
                // With flat lists and QP 24, a level is multiplied by its
                // normalisation factor.
                let mut expected = Coefficients::new();
                for &(i, level) in &want {
                    match cat {
                        1 | 2 => expected.luma4(3, &scale, quantiser).put_scanned(field, first + i, level),
                        4 => expected.chroma(1, 2, &scale, quantiser).put_scanned(field, first + i, level),
                        5 => expected.luma8(2, &scale, quantiser).put_scanned(field, i, level),
                        _ => {}
                    }
                    large += (level.abs() > 15) as usize;
                }
                assert!([0, 3].contains(&cat) || coeffs.has_same_levels(&expected), "{what}");
                blocks[cat] += 1;
            }
        }
        assert!(blocks.iter().all(|&n| n > 1000) && large > 1000, "{blocks:?} {large}");
        assert_eq!(tables::ZIGZAG_4X4[2], 4);
    }
}

// ---------- proofs (docs/contracts-and-proofs.md) ----------

#[cfg(kani)]
mod proofs {
    use super::*;

    /// Registers as they are before a bin: codIRange from 256 to 510, and
    /// codIOffset less than it, with 16 to 47 bits read ahead.
    fn registers() -> Registers<'static> {
        let r = Registers { data: &[], byte_pos: 0, range: kani::any(), low: kani::any(), avail: kani::any() };
        kani::assume(r.range >= 256 && r.range <= 510 && r.avail >= 16 && r.avail < 48);
        kani::assume(r.low < (r.range as u64) << r.avail);
        r
    }

    fn is_valid(r: &Registers) -> bool {
        r.range >= 256 && r.range <= 510 && r.low < (r.range as u64) << r.avail
    }

    /// For all registers and context variables, a decision does what 9.3.3.2.1
    /// says, takes at most 6 bits, and leaves registers that are valid.
    #[kani::proof]
    fn a_decision_is_that_of_the_standard() {
        let (before, value) = (registers(), kani::any::<u8>());
        kani::assume(value < 126);
        let mut contexts = [0; 512];
        contexts[0] = value;
        let mut after = before;
        let bin = after.decision(&mut contexts, 0);

        let (state, mps) = ((value / 2) as usize, value % 2 == 1);
        let lps = RANGE_TAB_LPS[state][(before.range >> 6 & 3) as usize] as u32;
        let offset = before.low >> before.avail;
        let is_lps = offset >= (before.range - lps) as u64;
        assert!(bin == (mps ^ is_lps));
        let next = if is_lps { TRANS_IDX_LPS[state] } else { TRANS_IDX_MPS[state] };
        assert!(contexts[0] / 2 == next && (contexts[0] % 2 == 1) == (mps ^ (is_lps && state == 0)));
        let taken = before.avail - after.avail;
        let range = if is_lps { lps } else { before.range - lps };
        assert!(taken <= 6 && after.range == range << taken);
        let rest = if is_lps { before.low - (((before.range - lps) as u64) << before.avail) } else { before.low };
        assert!(after.low == rest);
        assert!(is_valid(&after));
    }

    /// The same for a bypass bin, and for a terminate bin of 0.
    #[kani::proof]
    fn the_other_bins_leave_valid_registers() {
        let before = registers();
        let mut after = before;
        let bin = after.bypass();
        let offset = before.low >> (before.avail - 1);
        assert!(bin == (offset >= before.range as u64));
        assert!(after.avail == before.avail - 1 && after.range == before.range && is_valid(&after));
        let mut last = before;
        let end = last.terminate();
        assert!(end == (before.low >> before.avail >= before.range as u64 - 2));
        assert!(end || is_valid(&last) && before.avail - last.avail <= 1);
    }
}
