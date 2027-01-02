//! High-profile CABAC for H.264 I, P and B slices (§7.3.5 and §9.3).

use super::{Decoder, MbInfo, MbKind, SliceKind};
use super::inter::{InterMb, PredSyntax};
use super::transform::{Block, Coefficients};
use super::tables::{
    RANGE_TAB_LPS, TRANS_IDX_MPS, TRANS_IDX_LPS, CABAC_INIT_I,
    CABAC_INIT_PB0, CABAC_INIT_PB1, CABAC_INIT_PB2,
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

// Tables 9-34, 9-40 and 9-42. The first six categories cover luma
// and subsampled chroma. The last eight are Cb and Cr in 4:4:4.
const CBF_BASE: [usize; 14] = [85, 89, 93, 97, 101, 1012, 460, 464, 468, 1016, 472, 476, 480, 1020];
const SIG_BASE: [usize; 14] = [105, 120, 134, 149, 152, 402, 484, 499, 513, 660, 528, 543, 557, 718];
const LAST_BASE: [usize; 14] = [166, 181, 195, 210, 213, 417, 572, 587, 601, 690, 616, 631, 645, 748];
const FIELD_SIG_BASE: [usize; 14] = [277, 292, 306, 321, 324, 436, 776, 791, 805, 675, 820, 835, 849, 733];
const FIELD_LAST_BASE: [usize; 14] = [338, 353, 367, 382, 385, 451, 864, 879, 893, 699, 908, 923, 937, 757];
const ABS_BASE: [usize; 14] = [227, 237, 247, 257, 266, 426, 952, 962, 972, 708, 982, 992, 1002, 766];

type Contexts = [u8; 1024];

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
        let context = contexts[ctx & 1023] as usize & 127;
        let lps = RANGE_TAB_LPS[context >> 1][(self.range >> 6 & 3) as usize] as u32;
        let mps = self.range.wrapping_sub(lps);
        let bound = (mps as u64).wrapping_shl(self.avail);
        let is_lps = self.low >= bound;
        let all = (is_lps as u64).wrapping_neg();
        self.low = self.low.wrapping_sub(bound & all);
        let range = mps ^ ((mps ^ lps) & all as u32);
        contexts[ctx & 1023] = NEXT[context | (is_lps as usize) << 7];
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
    let mut contexts = [0; 1024];
    for (context, &(m, n)) in contexts.iter_mut().zip(table) {
        let pre = (((m as i32 * slice_qp.clamp(0, 51)) >> 4) + n as i32).clamp(1, 126);
        *context = if pre <= 63 { (63 - pre) * 2 } else { (pre - 64) * 2 + 1 } as u8;
    }
    // In Tables 9-25 through 9-33 the additional categories start
    // with the same m,n pairs as their luma counterparts. Each copy
    // adapts independently. Table 9-26 labels row 541 as 641 between
    // 540 and 542 in the June 2026 edition.
    for cat in [6, 7, 8, 9, 10, 11, 12, 13] {
        let y = [0, 1, 2, 5][(cat - 6) % 4];
        let (sig, last) = match y {
            1 => (14, 14),
            5 => (15, 9),
            _ => (15, 15),
        };
        for (base, len) in [
            (SIG_BASE, sig), (LAST_BASE, last), (FIELD_SIG_BASE, sig),
            (FIELD_LAST_BASE, last), (ABS_BASE, 10),
        ] {
            contexts.copy_within(base[y]..base[y] + len, base[cat]);
        }
        let from = CBF_BASE[y.min(2)];
        contexts.copy_within(from..from + 4, CBF_BASE[cat]);
    }
    contexts.copy_within(93..97, CBF_BASE[5]);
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

/// §7.3.5.3.3. Returns the number of nonzero levels and whether
/// any of them lies beyond the DC position.
fn levels<const N: usize>(
    eng: &mut CabacEngine, block: &mut Block<N>, cat: usize, field: bool,
) -> (u8, bool) {
    let (sig_base, last_base, sig8) = if field {
        (FIELD_SIG_BASE[cat], FIELD_LAST_BASE[cat], &FIELD_SIG_8X8)
    } else {
        (SIG_BASE[cat], LAST_BASE[cat], &SIG_8X8)
    };
    let first = usize::from(matches!(cat, 1 | 4 | 7 | 11));
    let count = N - first;
    let (mut r, contexts) = (eng.registers, &mut eng.contexts);

    // Bit p of `significant` is set if there is a level at the position p.
    let mut significant = 0u64;
    let mut p = 0;
    loop {
        if p == count - 1 {
            significant |= 1 << p;
            break;
        }
        let (sig, last) = if N == 64 {
            (sig8[p] as usize, LAST_8X8[p] as usize)
        } else if N == 8 {
            // Equation 9-22 pairs the 4:2:2 chroma DC positions.
            let inc = (p / 2).min(2);
            (inc, inc)
        } else { (p, p) };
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
        if r.decision(contexts, ABS_BASE[cat] + one) {
            level = 2;
            let ctx = ABS_BASE[cat] + 5 + more;
            while level < 15 && r.decision(contexts, ctx) {
                level += 1;
            }
            if level == 15 {
                level += suffix(&mut r);
            }
            one = 0;
            more = (4 - usize::from(cat == 3)).min(more + 1);
        } else if one > 0 {
            one = 4.min(one + 1);
        }
        let sign = -(r.bypass() as i32);
        block.put_scanned(field, first + p, (level ^ sign) - sign);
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

// Positions in units of a transform block, with room for a left
// column and a top row. MBAFF boundaries can change the neighbouring
// macroblock and its row within the same column.
struct Grid([[u8; 5]; 5]);

impl Grid {
    fn new(
        dec: &Decoder, addr: usize, width: usize, height: usize, missing: u8,
        of: impl Fn(&MbInfo, usize, usize) -> u8,
    ) -> Self {
        let mut counts = [[0; 5]; 5];
        let (sx, sy) = (16 / width, 16 / height);
        let count = |x, y| {
            let adjacent = if dec.mbaff {
                dec.neighbour_info(addr, x, y).map(|(mb, u, v, _)| (mb, u, v))
            } else {
                nb(dec, addr, x.min(0), y.min(0)).map(|mb| (mb, (x & 15) as usize, (y & 15) as usize))
            };
            adjacent.filter(|(mb, ..)| mb.slice_id == dec.slice_id)
                .map_or(missing, |(mb, u, v)| of(mb, u / sx, v / sy))
        };
        for y in 0..height { counts[y + 1][0] = count(-1, (y * sy) as i32); }
        for x in 0..width { counts[0][x + 1] = count((x * sx) as i32, -1); }
        Grid(counts)
    }

    fn increment(&self, x: usize, y: usize) -> usize {
        (self.0[y + 1][x] > 0) as usize + 2 * (self.0[y][x + 1] > 0) as usize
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
/// the arithmetic decoder starts anew behind them. The bits in front of that byte
/// should be zero, but x264 writes others into some pictures.
fn read_pcm(dec: &mut Decoder, eng: &mut CabacEngine, mb_addr: usize) -> R<()> {
    let begin = eng.registers.bit_pos().div_ceil(8);
    let data = eng.registers.data;
    let bytes = data.get(begin..).ok_or_else(|| corrupt("invalid_bitstream", "truncated PCM data"))?;
    let mut br = super::BitReader::new(bytes);
    let qp = super::qp_pred(dec, mb_addr);
    super::cavlc::decode_ipcm(dec, &mut br, mb_addr, qp)?;
    // Each plane has a multiple of 8 samples, so they end with a whole byte at any depth.
    eng.registers = Registers::start(data, begin + br.pos_bits() / 8)?;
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
            mvd_abs = super::inter::parse_pred(dec, im, false, &mut syn)?;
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
        super::pred::intra_modes(dec, mb_addr, use_8x8, || Ok(decode_rem_mode(eng)))?
    };
    let intra16_mode = if let MbTypeI::I16 { mode, .. } = mbt { mode } else { 0 };

    // intra_chroma_pred_mode
    let cat = dec.sps.chroma_array_type();
    let subsampled = matches!(cat, 1 | 2);
    let chroma_mode = if is_inter || !subsampled {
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
        if !subsampled && chroma_cbp != 0 {
            return Err(corrupt("invalid_bitstream", "unexpected chroma pattern in Intra_16x16"));
        }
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
        let chroma = if !subsampled || eng.decode_bin(CTX_CBP_CHROMA0 + inc0) == 0 {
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
    let mut qp = super::qp_pred(dec, mb_addr);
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
    qp = super::cavlc::apply_delta(dec, qp, delta)?;

    // residual(): the levels of each block go straight to its coefficients.
    let mut info = MbInfo { mvd: mvd_abs, ..Default::default() };
    if cbp != 0 || is_i16 {
        let (left, top) = (nb(dec, mb_addr, -1, 0), nb(dec, mb_addr, 0, -1));
        // coded_block_flag of a block that is not available counts as 1 for an
        // intra macroblock and as 0 for an inter macroblock (§9.3.3.1.1.9).
        let missing = !is_inter as u8;
        let (scale, quantiser) = (&dec.scale, dec.quantiser(is_inter, qp));

        for plane in 0usize..if cat == 3 { 3 } else { 1 } {
            let dc_cat = [0, 6, 10][plane];
            let large_cat = [5, 9, 13][plane];
            let base = plane.saturating_sub(1) * 16;
            if is_i16 {
                let count = |mb: Option<&MbInfo>| mb.map_or(missing, |m| {
                    if plane == 0 { m.tc_luma_dc } else { m.tc_chroma_dc[plane - 1] }
                });
                let increment = (count(left) > 0) as usize + 2 * (count(top) > 0) as usize;
                if eng.decode_bin(CBF_BASE[dc_cat] + increment) == 1 {
                    coeffs.luma_dc(plane, scale, quantiser, |block| {
                        let total = levels(eng, block, dc_cat, dec.field_mb).0;
                        if plane == 0 { info.tc_luma_dc = total; }
                        else { info.tc_chroma_dc[plane - 1] = total; }
                        Ok(())
                    })?;
                }
            }
            // For 8x8 coded_block_flag an adjacent 4x4 transform is
            // unavailable, except that PCM always contributes one.
            let mut grid = Grid::new(dec, mb_addr, 4, 4, missing, |mb, x, y| {
                if use_8x8 && !mb.use_8x8 && mb.kind != MbKind::IPcm { return 0; }
                let i = y * 4 + x;
                if plane == 0 { mb.tc_luma[i] } else { mb.tc_chroma[base + i] }
            });
            for q in (0..4).filter(|q| luma_cbp >> q & 1 != 0) {
                let (x0, y0) = (q % 2 * 2, q / 2 * 2);
                if use_8x8 {
                    if cat == 3 && eng.decode_bin(CBF_BASE[large_cat] + grid.increment(x0, y0)) == 0 {
                        continue;
                    }
                    let mut block = coeffs.luma8(plane, q, scale, quantiser);
                    let (total, ac) = levels(eng, &mut block, large_cat, dec.field_mb);
                    block.finish()?;
                    coeffs.use_luma(plane, 4 * q, ac);
                    for y in y0 + 1..=y0 + 2 {
                        grid.0[y][x0 + 1..=x0 + 2].fill(total);
                    }
                    continue;
                }
                let category = dc_cat + if is_i16 { 1 } else { 2 };
                for s in 0..4 {
                    let (x, y) = (x0 + s % 2, y0 + s / 2);
                    if eng.decode_bin(CBF_BASE[category] + grid.increment(x, y)) == 1 {
                        let mut block = coeffs.luma4(plane, 4 * q + s, scale, quantiser);
                        let (total, ac) = levels(eng, &mut block, category, dec.field_mb);
                        block.finish()?;
                        coeffs.use_luma(plane, 4 * q + s, ac);
                        grid.0[y + 1][x + 1] = total;
                    }
                }
            }
            let counts: &mut [u8] = if plane == 0 { &mut info.tc_luma } else { &mut info.tc_chroma[base..base + 16] };
            for (row, source) in counts.chunks_exact_mut(4).zip(&grid.0[1..]) {
                row.copy_from_slice(&source[1..]);
            }
        }
        if chroma_cbp > 0 {
            for c in 0..2 {
                let count = |mb: Option<&MbInfo>| mb.map_or(missing, |mb| mb.tc_chroma_dc[c]);
                let increment = (count(left) > 0) as usize + 2 * (count(top) > 0) as usize;
                if eng.decode_bin(CBF_BASE[3] + increment) == 0 { continue; }
                if cat == 2 {
                    coeffs.chroma_dc422(c, scale, quantiser, |block| {
                        info.tc_chroma_dc[c] = levels(eng, block, 3, dec.field_mb).0;
                        Ok(())
                    })?;
                } else {
                    coeffs.chroma_dc(c, scale, quantiser, |block| {
                        info.tc_chroma_dc[c] = levels(eng, block, 3, dec.field_mb).0;
                        Ok(())
                    })?;
                }
            }
        }
        if chroma_cbp > 1 {
            let height = if cat == 2 { 4 } else { 2 };
            for c in 0..2 {
                let mut grid = Grid::new(dec, mb_addr, 2, height, missing, |mb, x, y| mb.tc_chroma[16 * c + 2 * y + x]);
                for b in 0..2 * height {
                    let (x, y) = (b % 2, b / 2);
                    if eng.decode_bin(CBF_BASE[4] + grid.increment(x, y)) == 1 {
                        let mut block = coeffs.chroma(c, b, scale, quantiser);
                        let (total, _) = levels(eng, &mut block, 4, dec.field_mb);
                        block.finish()?;
                        coeffs.use_chroma(c, b);
                        grid.0[y + 1][x + 1] = total;
                        info.tc_chroma[16 * c + b] = total;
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
        super::inter::derive_motion(dec, mb_addr, im)?;
        dec.pic.mbs[mb_addr].present = true;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_resolution_initial_states_and_adaptation() {
        // Table 9-33, QP 32. The three 8x8 contexts start identically
        // but decoding a luma flag must not update Cb or Cr.
        for (kind, idc, initial) in [
            (SliceKind::I, 0, 1), (SliceKind::P, 0, 9), (SliceKind::P, 1, 11), (SliceKind::B, 2, 11),
        ] {
            let mut eng = CabacEngine::new(&[0; 8], 0, 32, kind, idc).unwrap();
            assert_eq!(eng.contexts[1012], initial);
            eng.decode_bin(1012);
            assert_ne!(eng.contexts[1012], initial);
            assert_eq!(eng.contexts[1016], initial);
            assert_eq!(eng.contexts[1020], initial);
        }
    }
}
