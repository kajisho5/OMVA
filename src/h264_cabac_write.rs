//! Writes macroblocks with CABAC (§9.3.4): the arithmetic encoder, and the
//! syntax of §7.3.5 for the kinds of macroblocks that the encoder chooses.
//!
//! What selects a context is read from the macroblocks of the picture, exactly
//! where the reader next door reads it.

use super::{
    initial_contexts, mvd_term, nb, neighbour_chroma_cbp, ref_term, Contexts, Grid, ABS_BASE, CBF_BASE, CTX_CBP_CHROMA0,
    CTX_CBP_CHROMA1, CTX_CBP_LUMA, CTX_CHROMA_MODE0, CTX_CHROMA_MODE_CONT, CTX_MB_TYPE, CTX_MB_TYPE_B, CTX_MB_TYPE_P,
    CTX_MVD_X, CTX_MVD_Y, CTX_PREV_INTRA, CTX_QP_DELTA0, CTX_QP_DELTA1, CTX_QP_DELTA2, CTX_REF_IDX, CTX_SKIP_B,
    CTX_SKIP_P, CTX_SUB_TYPE_B, CTX_SUB_TYPE_P, CTX_TRANSFORM8X8, LAST_8X8, LAST_BASE, NEXT, SIG_8X8, SIG_BASE,
};
use crate::h264::inter::{InterMb, PredSyntax};
use crate::h264::tables::RANGE_TAB_LPS;
use crate::h264::{Decoder, MbInfo, MbKind, SliceKind};
use crate::R;

/// The arithmetic encoder (§9.3.4.2). It writes behind the bytes it gets.
///
/// `low` is codILow with the bits that have left its 10-bit register but are not
/// in `bytes` yet: `held` of them. A carry goes on into `bytes`, so that no bits
/// have to be counted as outstanding.
///
/// Between two calls, `held` is from -1 to 31, `range` from 256 to 510, and `low`
/// and `range` together are at most 2^(held + 11). So a carry is at most 1, and
/// nothing is ever lost at the top of `low`. `mod proofs` shows this.
pub struct Writer {
    bytes: Vec<u8>,
    low: u64,
    range: u32,
    /// The first bit that leaves the register is no part of the stream, so this
    /// begins at -1.
    held: i32,
    contexts: Contexts,
}

/// What `Writer::go_back` needs.
pub struct Mark {
    low: u64,
    range: u32,
    held: i32,
    contexts: Contexts,
    len: usize,
    /// The last bytes, which a carry can still change.
    tail: Vec<u8>,
}

impl Writer {
    /// Begins a slice whose header, with the bits that align it, is `bytes`.
    pub fn new(bytes: Vec<u8>, slice_qp: i32, kind: SliceKind, cabac_init_idc: u32) -> R<Writer> {
        let contexts = initial_contexts(slice_qp, kind, cabac_init_idc)?;
        Ok(Writer { bytes, low: 0, range: 510, held: -1, contexts })
    }

    /// The states that the next bins start from.
    pub fn contexts(&self) -> &Contexts {
        &self.contexts
    }

    pub fn mark(&self) -> Mark {
        // A carry stops at the first byte that is not 255.
        let from = self.bytes.iter().rposition(|&byte| byte != 255).unwrap_or(0);
        let (low, range, held, contexts) = (self.low, self.range, self.held, self.contexts);
        Mark { low, range, held, contexts, len: from, tail: self.bytes[from..].to_vec() }
    }

    /// Forgets everything that was written behind the mark.
    pub fn go_back(&mut self, to: Mark) {
        self.bytes.truncate(to.len);
        self.bytes.extend_from_slice(&to.tail);
        (self.low, self.range, self.held, self.contexts) = (to.low, to.range, to.held, to.contexts);
    }

    /// How many bits there are, up to the ones the register still holds.
    pub fn bits(&self) -> u64 {
        (self.bytes.len() as u64 * 8).wrapping_add_signed(self.held as i64)
    }

    /// Moves whole bytes from `low` to `bytes`.
    fn drain(&mut self) {
        while self.held >= 8 {
            let below = (self.held + 2) as u32;
            let byte = self.low >> below;
            self.low &= (1 << below) - 1;
            self.held -= 8;
            if byte > 255 {
                self.carry();
            }
            self.bytes.push(byte as u8);
        }
    }

    #[cold]
    fn carry(&mut self) {
        for byte in self.bytes.iter_mut().rev() {
            *byte = byte.wrapping_add(1);
            if *byte != 0 {
                break;
            }
        }
    }

    #[inline(always)]
    fn renormalise(&mut self) {
        let n = self.range.leading_zeros() - 23;
        self.range <<= n;
        self.low <<= n;
        self.held += n as i32;
        if self.held >= 32 {
            self.drain();
        }
    }

    /// EncodeDecision (§9.3.4.2)
    #[inline(always)]
    fn bin(&mut self, ctx: usize, bin: bool) {
        let context = self.contexts[ctx & 511] as usize & 127;
        let lps = RANGE_TAB_LPS[context >> 1][(self.range >> 6 & 3) as usize] as u32;
        self.range -= lps;
        let is_lps = bin != (context & 1 != 0);
        if is_lps {
            self.low += self.range as u64;
            self.range = lps;
        }
        self.contexts[ctx & 511] = NEXT[context | (is_lps as usize) << 7];
        self.renormalise();
    }

    /// EncodeBypass (§9.3.4.4)
    #[inline(always)]
    fn bypass(&mut self, bin: bool) {
        self.low <<= 1;
        if bin {
            self.low += self.range as u64;
        }
        self.held += 1;
        if self.held >= 32 {
            self.drain();
        }
    }

    /// EncodeTerminate (§9.3.4.5): whether the slice ends here, or whether an
    /// Intra macroblock type is I_PCM. Behind a bin of 1, `finish` or `pcm` has
    /// to follow.
    pub fn terminate(&mut self, bin: bool) {
        self.range -= 2;
        if bin {
            self.low += self.range as u64;
            self.range = 2;
        }
        self.renormalise();
    }

    /// EncodeFlush: writes the rest of the register. The last bit is 1, which at
    /// the end of a slice is the stop bit of the NAL unit. Zeros align it.
    fn flush(&mut self) {
        // Three bits of the register count: bit 9, bit 8, and the last one.
        self.low = (self.low >> 7 | 1) << 10;
        self.held += 3;
        // Fill the last byte.
        let missing = -self.held & 7;
        self.low <<= missing;
        self.held += missing;
        self.drain();
    }

    /// The payload of the NAL unit, complete with its trailing bits.
    pub fn finish(mut self) -> Vec<u8> {
        self.flush();
        self.bytes
    }

    /// The samples of an I_PCM macroblock: luma, Cb and Cr, row by row. The
    /// encoder starts anew behind them (§9.3.1.2), but keeps its contexts.
    fn pcm(&mut self, samples: &[u8]) {
        self.flush();
        self.bytes.extend_from_slice(samples);
        (self.low, self.range, self.held) = (0, 510, -1);
    }
}

/// The levels of a macroblock, each block in the order of its scan.
#[derive(Clone)]
pub struct Levels {
    /// The DC levels of an Intra_16x16 macroblock.
    pub luma_dc: [i32; 16],
    /// By the number of the 4x4 block in decoding order. Intra_16x16 has no
    /// level at the first position. With the transform of 8x8, four blocks one after the
    /// other are the 64 levels of one.
    pub luma: [[i32; 16]; 16],
    pub chroma_dc: [[i32; 4]; 2],
    /// Without a level at the first position.
    pub chroma: [[[i32; 16]; 4]; 2],
}

impl Levels {
    pub const NONE: Levels =
        Levels { luma_dc: [0; 16], luma: [[0; 16]; 16], chroma_dc: [[0; 4]; 2], chroma: [[[0; 16]; 4]; 2] };

    /// CodedBlockPattern (§7.4.5). Of an Intra_16x16 macroblock, either all luma
    /// blocks count as coded or none.
    pub fn pattern(&self, is_i16: bool) -> u32 {
        let any = |blocks: &[[i32; 16]]| blocks.as_flattened().iter().any(|&level| level != 0);
        let mut luma = (0..4).map(|q| (any(&self.luma[4 * q..4 * q + 4]) as u32) << q).sum();
        if is_i16 && luma != 0 {
            luma = 15;
        }
        let chroma = if any(self.chroma.as_flattened()) {
            2
        } else {
            self.chroma_dc.as_flattened().iter().any(|&level| level != 0) as u32
        };
        luma | chroma << 4
    }
}

impl Writer {
    /// residual_block_cabac (§7.3.5.3.3) behind its coded_block_flag, for a
    /// block with a level. `CAT` is ctxBlockCat. Returns how many levels it has.
    pub(super) fn levels<const CAT: usize>(&mut self, levels: &[i32]) -> u8 {
        let last = levels.iter().rposition(|&level| level != 0).unwrap_or(0);
        for (p, &level) in levels.iter().enumerate().take(levels.len() - 1) {
            let (sig, ending) = if CAT == 5 { (SIG_8X8[p] as usize, LAST_8X8[p] as usize) } else { (p, p) };
            self.bin(SIG_BASE[CAT] + sig, level != 0);
            if level != 0 {
                self.bin(LAST_BASE[CAT] + ending, p == last);
                if p == last {
                    break;
                }
            }
        }
        // `one` and `more` select contexts as they do in the reader.
        let (mut one, mut more, mut total) = (1, 0, 0);
        for &level in levels[..=last].iter().rev().filter(|&&level| level != 0) {
            let size = level.unsigned_abs();
            self.bin(ABS_BASE[CAT] + one, size > 1);
            if size > 1 {
                let ctx = ABS_BASE[CAT] + 5 + more;
                (2..size.min(15)).for_each(|_| self.bin(ctx, true));
                if size < 15 {
                    self.bin(ctx, false);
                } else {
                    self.exp_golomb(size - 15, 0);
                }
                one = 0;
                more = 4.min(more + 1);
            } else if one > 0 {
                one = 4.min(one + 1);
            }
            self.bypass(level < 0);
            total += 1;
        }
        total
    }

    /// The suffix of a UEGk binarization (§9.3.2.3).
    fn exp_golomb(&mut self, mut value: u32, mut k: u32) {
        while value >= 1 << k {
            self.bypass(true);
            value -= 1 << k;
            k += 1;
        }
        self.bypass(false);
        for bit in (0..k).rev() {
            self.bypass(value >> bit & 1 != 0);
        }
    }

    /// coded_block_flag, and the levels if there are any.
    fn block<const CAT: usize>(&mut self, increment: usize, levels: &[i32]) -> u8 {
        let is_coded = levels.iter().any(|&level| level != 0);
        self.bin(CBF_BASE[CAT] + increment, is_coded);
        if is_coded { self.levels::<CAT>(levels) } else { 0 }
    }
}

/// How many levels the luma blocks beside a macroblock have.
pub fn luma_grid(dec: &Decoder, addr: usize, is_inter: bool) -> Grid<5> {
    Grid::new(nb(dec, addr, -1, 0), nb(dec, addr, 0, -1), !is_inter as u8, |mb, x, y| mb.tc_luma[y * 4 + x])
}

/// The same for the blocks of Cb (`c` = 0) or Cr.
pub fn chroma_grid(dec: &Decoder, addr: usize, is_inter: bool, c: usize) -> Grid<3> {
    Grid::new(nb(dec, addr, -1, 0), nb(dec, addr, 0, -1), !is_inter as u8, |mb, x, y| mb.tc_chroma[4 * c + 2 * y + x])
}

/// mb_skip_flag of a macroblock of a P or a B slice.
pub fn skip_flag(dec: &Decoder, w: &mut Writer, mb_addr: usize, skip: bool) {
    let counts = |mb: Option<&MbInfo>| mb.is_some_and(|mb| !mb.skip) as usize;
    let increment = counts(nb(dec, mb_addr, -1, 0)) + counts(nb(dec, mb_addr, 0, -1));
    let first = if dec.slice_kind == SliceKind::B { CTX_SKIP_B } else { CTX_SKIP_P };
    w.bin(first + increment, skip);
}

/// An I_PCM macroblock, whose samples are `samples`.
pub fn pcm(dec: &Decoder, w: &mut Writer, mb_addr: usize, samples: &[u8]) {
    let first = intra_prefix(dec, w, mb_addr).unwrap_or_else(|| CTX_MB_TYPE + not_i4x4(dec, mb_addr));
    w.bin(first, true);
    w.terminate(true);
    w.pcm(samples);
}

/// The bins that tell the types of intra macroblocks from the others in a P or a B slice,
/// and the context of the bin behind them. `None` in an I slice.
fn intra_prefix(dec: &Decoder, w: &mut Writer, mb_addr: usize) -> Option<usize> {
    match dec.slice_kind {
        SliceKind::I => None,
        SliceKind::P => {
            w.bin(CTX_MB_TYPE_P, true);
            Some(CTX_MB_TYPE_P + 3)
        }
        SliceKind::B => {
            w.bin(CTX_MB_TYPE_B + not_direct(dec, mb_addr), true);
            for (context, bin) in [(3, true), (4, true), (5, true), (5, false), (5, true)] {
                w.bin(CTX_MB_TYPE_B + context, bin);
            }
            Some(CTX_MB_TYPE_B + 5)
        }
    }
}

/// The context increment of mb_type in a B slice.
fn not_direct(dec: &Decoder, mb_addr: usize) -> usize {
    let counts = |mb: Option<&MbInfo>| mb.is_some_and(|mb| !mb.direct16) as usize;
    counts(nb(dec, mb_addr, -1, 0)) + counts(nb(dec, mb_addr, 0, -1))
}

/// mb_type 0..=22 of an inter macroblock in a B slice (Table 9-37(b)).
fn b_type(dec: &Decoder, w: &mut Writer, mb_addr: usize, t: u32) {
    w.bin(CTX_MB_TYPE_B + not_direct(dec, mb_addr), t > 0);
    if t == 0 {
        return;
    }
    w.bin(CTX_MB_TYPE_B + 3, t > 2);
    if t < 3 {
        return w.bin(CTX_MB_TYPE_B + 5, t == 2);
    }
    // Four bins, and a fifth one for the types that do not fit them.
    let (four, fifth) = match t {
        11 => (14, None),
        22 => (15, None),
        3..=10 => (t - 3, None),
        _ => ((t + 4) / 2, Some(t % 2 == 1)),
    };
    w.bin(CTX_MB_TYPE_B + 4, four & 8 != 0);
    for bit in [4, 2, 1] {
        w.bin(CTX_MB_TYPE_B + 5, four & bit != 0);
    }
    if let Some(bin) = fifth {
        w.bin(CTX_MB_TYPE_B + 5, bin);
    }
}

/// The context increment of mb_type in an I slice.
fn not_i4x4(dec: &Decoder, mb_addr: usize) -> usize {
    let counts = |mb: Option<&MbInfo>| mb.is_some_and(|mb| mb.kind != MbKind::INxN) as usize;
    counts(nb(dec, mb_addr, -1, 0)) + counts(nb(dec, mb_addr, 0, -1))
}

/// mb_type of an Intra_16x16 macroblock behind its first bin.
fn i16_type(w: &mut Writer, mb: &MbInfo, luma: usize, chroma: [usize; 2], mode: [usize; 2]) {
    w.terminate(false);
    w.bin(luma, mb.cbp & 15 != 0);
    let pattern = mb.cbp >> 4;
    w.bin(chroma[0], pattern != 0);
    if pattern != 0 {
        w.bin(chroma[1], pattern == 2);
    }
    w.bin(mode[0], mb.intra16_mode & 2 != 0);
    w.bin(mode[1], mb.intra16_mode & 1 != 0);
}

/// Writes the motion of a macroblock while `parse_pred` asks for it, so that the
/// order and the contexts are those of the reader.
struct Motion<'a> {
    dec: &'a Decoder,
    w: &'a mut Writer,
    mb_addr: usize,
    of: &'a InterMb,
    /// How many sub-macroblocks have their type.
    subs: usize,
}

impl Motion<'_> {
    /// The partition with the 4x4 block (x, y).
    fn partition(&self, x: usize, y: usize) -> usize {
        match self.of.shape {
            0 => 0,
            1 => y / 2,
            2 => x / 2,
            _ => y / 2 * 2 + x / 2,
        }
    }
}

impl PredSyntax for Motion<'_> {
    /// Every sub-macroblock is one block of 8x8 samples.
    fn sub_mb_type(&mut self) -> R<u32> {
        let (of, w, q) = (self.of, &mut *self.w, self.subs);
        self.subs += 1;
        if self.dec.slice_kind == SliceKind::P {
            w.bin(CTX_SUB_TYPE_P, true);
            return Ok(0);
        }
        // Table 9-38(b), the first four types
        w.bin(CTX_SUB_TYPE_B, !of.sub_direct[q]);
        if of.sub_direct[q] {
            return Ok(0);
        }
        let is_both = of.part_pred[q] == [true; 2];
        w.bin(CTX_SUB_TYPE_B + 1, is_both);
        if is_both {
            w.bin(CTX_SUB_TYPE_B + 2, false);
            w.bin(CTX_SUB_TYPE_B + 3, false);
            w.bin(CTX_SUB_TYPE_B + 3, false);
            return Ok(3);
        }
        w.bin(CTX_SUB_TYPE_B + 3, of.part_pred[q][1]);
        Ok(1 + of.part_pred[q][1] as u32)
    }

    fn ref_idx(&mut self, list: usize, x: usize, y: usize, cur: &[[i8; 16]; 2]) -> R<u32> {
        let number = self.of.ref_idx[list][self.partition(x, y)] as u32;
        let (x, y) = (x as i32, y as i32);
        let term = |x, y| ref_term(self.dec, self.mb_addr, list, x, y, cur);
        let mut context = term(x - 1, y) + 2 * term(x, y - 1);
        for n in 0..=number {
            self.w.bin(CTX_REF_IDX + context, n < number);
            context = context / 4 + 4;
        }
        Ok(number)
    }

    fn mvd(&mut self, list: usize, comp: usize, x: usize, y: usize, cur: &[[[u8; 2]; 16]; 2]) -> R<i32> {
        let value = self.of.mvd[list][self.partition(x, y)][0][comp] as i32;
        let term = |x: i32, y: i32| mvd_term(self.dec, self.mb_addr, list, comp, x, y, cur);
        let (x, y) = (x as i32, y as i32);
        let sum = term(x - 1, y) + term(x, y - 1);
        let increment = if sum < 3 { 0 } else if sum <= 32 { 1 } else { 2 };
        let base = if comp == 0 { CTX_MVD_X } else { CTX_MVD_Y };
        let size = value.unsigned_abs();
        self.w.bin(base + increment, size > 0);
        if size > 0 {
            // UEG3 with uCoff 9: the context moves on up to the fifth bin.
            for n in 1..size.min(9) {
                self.w.bin(base + 2 + (n as usize).min(4), true);
            }
            if size < 9 {
                self.w.bin(base + 2 + (size as usize).min(4), false);
            } else {
                self.w.exp_golomb(size - 9, 3);
            }
            self.w.bypass(value < 0);
        }
        Ok(value)
    }
}

/// A macroblock that is neither skipped nor I_PCM. `mb` states its kind, its
/// modes and its coded block pattern; `delta` is mb_qp_delta. The result is
/// `mb` with what later macroblocks take their contexts from. `inter` is there
/// for an inter macroblock.
pub fn macroblock(
    dec: &Decoder,
    w: &mut Writer,
    mb_addr: usize,
    mut mb: MbInfo,
    inter: Option<&InterMb>,
    rem_modes: &[Option<u8>; 16],
    levels: &Levels,
    delta: i32,
) -> R<MbInfo> {
    let (left, top) = (nb(dec, mb_addr, -1, 0), nb(dec, mb_addr, 0, -1));
    let is_i16 = mb.kind == MbKind::I16;
    let has_large = |mb: Option<&MbInfo>| mb.is_some_and(|mb| mb.use_8x8) as usize;
    let transform = CTX_TRANSFORM8X8 + has_large(left) + has_large(top);
    if let Some(inter) = inter {
        let mut again = if dec.slice_kind == SliceKind::B {
            let t = inter.b_type();
            b_type(dec, w, mb_addr, t);
            InterMb::from_b_type(t)
        } else {
            // Table 9-37(a)
            let shape = inter.shape;
            w.bin(CTX_MB_TYPE_P, false);
            w.bin(CTX_MB_TYPE_P + 1, shape == 1 || shape == 2);
            match shape {
                1 | 2 => w.bin(CTX_MB_TYPE_P + 3, shape == 1),
                _ => w.bin(CTX_MB_TYPE_P + 2, shape == 3),
            }
            InterMb::from_p_type(shape as u32)
        };
        let mut motion = Motion { dec, w: &mut *w, mb_addr, of: inter, subs: 0 };
        mb.mvd = crate::h264::inter::parse_pred(dec, &mut again, false, &mut motion)?;
    } else {
        if let Some(base) = intra_prefix(dec, w, mb_addr) {
            w.bin(base, is_i16);
            if is_i16 {
                i16_type(w, &mb, base + 1, [base + 2; 2], [base + 3; 2]);
            }
        } else {
            w.bin(CTX_MB_TYPE + not_i4x4(dec, mb_addr), is_i16);
            if is_i16 {
                let base = CTX_MB_TYPE;
                i16_type(w, &mb, base + 3, [base + 4, base + 5], [base + 6, base + 7]);
            }
        }
        if !is_i16 {
            w.bin(transform, mb.use_8x8);
            for rem in &rem_modes[..if mb.use_8x8 { 4 } else { 16 }] {
                w.bin(CTX_PREV_INTRA, rem.is_none());
                if let Some(rem) = rem {
                    (0..3).for_each(|bit| w.bin(CTX_PREV_INTRA + 1, rem >> bit & 1 != 0));
                }
            }
        }
        let counts = |mb: Option<&MbInfo>| mb.is_some_and(|mb| mb.chroma_mode != 0) as usize;
        w.bin(CTX_CHROMA_MODE0 + counts(left) + counts(top), mb.chroma_mode > 0);
        if mb.chroma_mode > 0 {
            w.bin(CTX_CHROMA_MODE_CONT, mb.chroma_mode > 1);
            if mb.chroma_mode > 1 {
                w.bin(CTX_CHROMA_MODE_CONT, mb.chroma_mode > 2);
            }
        }
    }

    // coded_block_pattern
    if !is_i16 {
        for q in 0..4 {
            let is_empty = |cbp: u32, q: usize| cbp >> q & 1 == 0;
            let a = if q % 2 == 1 { is_empty(mb.cbp, q - 1) } else { left.is_some_and(|m| is_empty(m.cbp, q + 1)) };
            let b = if q >= 2 { is_empty(mb.cbp, q - 2) } else { top.is_some_and(|m| is_empty(m.cbp, q + 2)) };
            w.bin(CTX_CBP_LUMA + a as usize + 2 * b as usize, !is_empty(mb.cbp, q));
        }
        let chroma = (mb.cbp >> 4) as i32;
        let [a, b] = [left, top].map(|m| neighbour_chroma_cbp(m).unwrap_or(0));
        w.bin(CTX_CBP_CHROMA0 + (a > 0) as usize + 2 * (b > 0) as usize, chroma > 0);
        if chroma > 0 {
            w.bin(CTX_CBP_CHROMA1 + (a == 2) as usize + 2 * (b == 2) as usize, chroma == 2);
        }
    }
    if inter.is_some() && mb.cbp & 15 != 0 {
        w.bin(transform, mb.use_8x8);
    }
    if mb.cbp == 0 && !is_i16 {
        return Ok(mb);
    }

    // mb_qp_delta (§9.3.2.7)
    let number = if delta > 0 { 2 * delta - 1 } else { -2 * delta };
    let first = CTX_QP_DELTA0 + dec.prev_mb_qp_delta_nonzero as usize;
    for n in 0..=number {
        w.bin([first, CTX_QP_DELTA1, CTX_QP_DELTA2][(n as usize).min(2)], n < number);
    }

    // residual (§7.3.5.3)
    let missing = inter.is_none() as u8;
    let beside = |count: &dyn Fn(&MbInfo) -> u8| {
        let is_coded = |mb: Option<&MbInfo>| (mb.map_or(missing, count) > 0) as usize;
        is_coded(left) + 2 * is_coded(top)
    };
    if is_i16 {
        mb.tc_luma_dc = w.block::<0>(beside(&|mb| mb.tc_luma_dc), &levels.luma_dc);
    }
    let mut grid = Grid::<5>::new(left, top, missing, |mb, x, y| mb.tc_luma[y * 4 + x]);
    for q in (0..4).filter(|q| mb.use_8x8 && mb.cbp >> q & 1 != 0) {
        let total = w.levels::<5>(levels.luma[4 * q..4 * q + 4].as_flattened());
        for block in 4 * q..4 * q + 4 {
            let (x, y) = crate::h264::luma4_pos(block);
            mb.tc_luma[4 * y + x] = total;
        }
    }
    for block in (0..16).filter(|block| !mb.use_8x8 && mb.cbp >> (block / 4) & 1 != 0) {
        let (x, y) = crate::h264::luma4_pos(block);
        let (increment, levels) = (grid.increment(x, y), &levels.luma[block]);
        let total = if is_i16 { w.block::<1>(increment, &levels[1..]) } else { w.block::<2>(increment, levels) };
        grid.0[y + 1][x + 1] = total;
        mb.tc_luma[4 * y + x] = total;
    }
    if mb.cbp >> 4 > 0 {
        for c in 0..2 {
            mb.tc_chroma_dc[c] = w.block::<3>(beside(&|mb| mb.tc_chroma_dc[c]), &levels.chroma_dc[c]);
        }
    }
    if mb.cbp >> 4 > 1 {
        for c in 0..2 {
            let mut grid = Grid::<3>::new(left, top, missing, |mb, x, y| mb.tc_chroma[4 * c + 2 * y + x]);
            for b in 0..4 {
                let (x, y) = (b % 2, b / 2);
                let total = w.block::<4>(grid.increment(x, y), &levels.chroma[c][b][1..]);
                grid.0[y + 1][x + 1] = total;
                mb.tc_chroma[4 * c + b] = total;
            }
        }
    }
    Ok(mb)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::h264::cabac::CabacEngine;

    fn random(state: &mut u64) -> u32 {
        *state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (*state >> 33) as u32
    }

    /// One thing that the arithmetic encoder can be asked for.
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Bin {
        Context(usize, bool),
        Bypass(bool),
        Terminate,
        Pcm(u8),
    }

    fn write(w: &mut Writer, bin: Bin) {
        match bin {
            Bin::Context(ctx, bin) => w.bin(ctx, bin),
            Bin::Bypass(bin) => w.bypass(bin),
            Bin::Terminate => w.terminate(false),
            Bin::Pcm(byte) => {
                w.terminate(true);
                w.pcm(&[byte; 3]);
            }
        }
    }

    /// Bins of all kinds. The rarer one of the two values comes `rare` times in
    /// 256, so that long runs of the likely one and carries both appear.
    fn bins(state: &mut u64, count: usize, rare: u32) -> Vec<Bin> {
        let one = |state: &mut u64| {
            let (kind, value) = (random(state) % 64, random(state) % 256 < rare);
            match kind {
                0..=44 => Bin::Context(random(state) as usize % 40, value),
                45..=60 => Bin::Bypass(value),
                61..=62 => Bin::Terminate,
                _ => Bin::Pcm(random(state) as u8),
            }
        };
        (0..count).map(|_| one(state)).collect()
    }

    /// The reader gets back every bin, wherever a slice ends, and has then read
    /// all bits but the stop bit and what aligns it.
    #[test]
    fn the_reader_gets_every_bin_back() {
        let mut state = 3;
        for round in 0..2000 {
            let (count, rare) = (random(&mut state) as usize % 300, [2, 60, 128][round % 3]);
            let bins = bins(&mut state, count, rare);
            let mut w = Writer::new(vec![0xAB], 26, SliceKind::I, 0).ok().unwrap();
            bins.iter().for_each(|&bin| write(&mut w, bin));
            w.terminate(true);
            let data = w.finish();

            let mut reader = CabacEngine::new(&data, 1, 26, SliceKind::I, 0).ok().unwrap();
            for (n, &bin) in bins.iter().enumerate() {
                let read = match bin {
                    Bin::Context(ctx, _) => Bin::Context(ctx, reader.decode_bin(ctx) == 1),
                    Bin::Bypass(_) => Bin::Bypass(reader.decode_bypass() == 1),
                    Bin::Terminate => {
                        assert!(!reader.decode_terminate(), "round {round}, bin {n}");
                        Bin::Terminate
                    }
                    Bin::Pcm(_) => {
                        assert!(reader.decode_terminate(), "round {round}, bin {n}");
                        let begin = reader.registers.bit_pos().div_ceil(8);
                        assert_eq!(data[begin], data[begin + 2]);
                        reader.registers = super::super::Registers::start(&data, begin + 3).ok().unwrap();
                        Bin::Pcm(data[begin])
                    }
                };
                assert_eq!(read, bin, "round {round}, bin {n}");
            }
            assert!(reader.decode_terminate(), "round {round}");
            assert_eq!(reader.registers.bit_pos().div_ceil(8), data.len(), "round {round}");
        }
    }

    /// After going back, the stream continues as if nothing had been written.
    #[test]
    fn going_back_leaves_no_trace() {
        let mut state = 9;
        for round in 0..1000 {
            let rare = [2, 60, 128][round % 3];
            let [before, forgotten, after] = [100, 200, 100].map(|count| bins(&mut state, count, rare));
            let mut with = Writer::new(Vec::new(), 30, SliceKind::P, 0).ok().unwrap();
            let mut without = Writer::new(Vec::new(), 30, SliceKind::P, 0).ok().unwrap();
            before.iter().for_each(|&bin| write(&mut with, bin));
            let mark = with.mark();
            forgotten.iter().for_each(|&bin| write(&mut with, bin));
            with.go_back(mark);
            after.iter().for_each(|&bin| write(&mut with, bin));
            before.iter().chain(&after).for_each(|&bin| write(&mut without, bin));
            assert_eq!(with.bits(), without.bits());
            with.terminate(true);
            without.terminate(true);
            assert!(with.finish() == without.finish(), "round {round}");
        }

        // A carry in between changes every byte back to the last one below 255.
        let mut w = Writer::new(vec![7, 255, 255], 30, SliceKind::I, 0).ok().unwrap();
        let mark = w.mark();
        w.carry();
        assert_eq!(w.bytes, [8, 0, 0]);
        w.go_back(mark);
        assert_eq!(w.bytes, [7, 255, 255]);
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    fn is_sound(w: &Writer) -> bool {
        (-1..=31).contains(&w.held)
            && (256..=510).contains(&w.range)
            && w.low + w.range as u64 <= 1 << (w.held + 11)
    }

    /// Every state that is allowed between two calls, with any context.
    fn any_writer() -> Writer {
        let (low, range, held, context) = (kani::any(), kani::any(), kani::any(), kani::any());
        kani::assume(low < 1 << 43);
        let w = Writer { bytes: Vec::new(), low, range, held, contexts: [context; 512] };
        kani::assume((-1..=31).contains(&held) && is_sound(&w));
        w
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn a_decision_keeps_the_register_sound() {
        let mut w = any_writer();
        // pStateIdx 63 is reserved for the end of a slice.
        kani::assume(w.contexts[0] & 127 < 126);
        w.bin(0, kani::any());
        assert!(is_sound(&w));
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn a_bypass_keeps_the_register_sound() {
        let mut w = any_writer();
        w.bypass(kani::any());
        assert!(is_sound(&w));
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn a_terminating_bin_keeps_the_register_sound() {
        let mut w = any_writer();
        w.terminate(false);
        assert!(is_sound(&w));
    }
}
