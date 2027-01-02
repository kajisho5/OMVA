//! H.264 in-loop deblocking filter (ITU-T H.264 §8.7).
//! 4:2:0, 8-bit, frame and field macroblocks, intra and inter pictures.
//!
//! The boundary strength of every 4-sample edge segment is derived from
//! the macroblock kinds, the coded-coefficient flags and the motion data
//! of the two blocks next to it (§8.7.2.1). The slice controls
//! (disable_deblocking_filter_idc and the two offsets) are those of the
//! slice that contains the macroblock being filtered.
//!
//! Sixteen lines across an edge are filtered at once, and the strengths of
//! all edges of a macroblock are derived at once. This code has no branches,
//! so that the compiler turns it into vector instructions on every target.
//! It computes with operations that wrap, because checks for overflows would
//! prevent that. `mod proofs` shows for all samples and limits that the
//! filters give what the standard defines in exact arithmetic.

use crate::h264::tables::QP_C_MAP;
use crate::h264::{Decoder, MbInfo, MbKind, Picture};
use crate::R;

// ---- Tables (§8.7.2.2) ----

const ALPHA_TABLE: [u8; 52] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 4, 4, 5, 6, 7, 8, 9, 10,
    12, 13, 15, 17, 20, 22, 25, 28, 32, 36, 40, 45, 50, 56, 63, 71, 80, 90,
    101, 113, 127, 144, 162, 182, 203, 226, 255, 255,
];

const BETA_TABLE: [u8; 52] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 2, 2, 3, 3, 3, 3, 4,
    4, 4, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13, 14, 14,
    15, 15, 16, 16, 17, 17, 18, 18,
];

const TC0_TABLE: [[u8; 52]; 3] = [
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

/// What limits the filter of an edge (§8.7.2.2): tC0 for bS 0 to 3, alpha and
/// beta.
#[derive(Clone, Copy)]
struct Thresholds {
    tc0: [u8; 4],
    alpha: u8,
    beta: u8,
}

impl Thresholds {
    fn new(qp_p: i32, qp_q: i32, alpha_off: i32, beta_off: i32) -> Thresholds {
        let average = (qp_p + qp_q + 1) >> 1;
        let a = (average + alpha_off).clamp(0, 51) as usize;
        let b = (average + beta_off).clamp(0, 51) as usize;
        let tc0 = [0, TC0_TABLE[0][a], TC0_TABLE[1][a], TC0_TABLE[2][a]];
        Thresholds { tc0, alpha: ALPHA_TABLE[a], beta: BETA_TABLE[b] }
    }

    /// No difference between samples is below a limit of zero.
    fn filter_nothing(&self) -> bool {
        self.alpha == 0 || self.beta == 0
    }
}

// ---- The filters (§8.7.2.3, §8.7.2.4) ----

/// One value for each of sixteen lines across an edge. The samples of a line
/// are p3 to p0 on one side of the edge and q0 to q3 on the other, with p0 and
/// q0 next to it.
type Lines = [u8; 16];

/// 0xFF if the condition holds, otherwise 0.
#[inline(always)]
fn mask(holds: bool) -> u8 {
    (holds as u8).wrapping_neg()
}

/// `a` where the mask is 0xFF, `b` where it is 0.
#[inline(always)]
fn pick(mask: u8, a: u8, b: u8) -> u8 {
    (a & mask) | (b & !mask)
}

/// Whether a line is filtered: its samples differ by less than the limits.
#[inline(always)]
fn filtered(p1: u8, p0: u8, q0: u8, q1: u8, alpha: u8, beta: u8) -> u8 {
    mask(p0.abs_diff(q0) < alpha) & mask(p1.abs_diff(p0) < beta) & mask(q1.abs_diff(q0) < beta)
}

/// p0 and q0 with bS below 4: brought nearer to each other, by `tc` at most.
#[inline(always)]
fn nearer(p1: u8, p0: u8, q0: u8, q1: u8, tc: u8) -> (u8, u8) {
    let wide = |v: u8| v as i16;
    let step = wide(q0).wrapping_sub(wide(p0)).wrapping_mul(4).wrapping_add(wide(p1)).wrapping_sub(wide(q1));
    let step = (step.wrapping_add(4) >> 3).max(wide(tc).wrapping_neg()).min(wide(tc));
    let (up, down) = (step.max(0) as u8, step.wrapping_neg().max(0) as u8);
    (p0.saturating_add(up).saturating_sub(down), q0.saturating_sub(up).saturating_add(down))
}

/// p1 with bS below 4, and q1 in the same way: the mean of `middle` and of the
/// sample on the other side, but at most `tc0` away from its present value.
#[inline(always)]
fn between(p2: u8, middle: u8, p1: u8, tc0: u8) -> u8 {
    let mean = (p2 & middle).wrapping_add((p2 ^ middle) >> 1);
    mean.max(p1.saturating_sub(tc0)).min(p1.saturating_add(tc0))
}

/// A line of luma with bS below 4: p2 to q2 become p1 to q1. `on` is 0 with
/// bS 0, otherwise 0xFF.
#[inline(always)]
fn luma_normal([p2, p1, p0, q0, q1, q2]: [u8; 6], alpha: u8, beta: u8, tc0: u8, on: u8) -> [u8; 4] {
    let on = on & filtered(p1, p0, q0, q1, alpha, beta);
    let ap = on & mask(p2.abs_diff(p0) < beta);
    let aq = on & mask(q2.abs_diff(q0) < beta);
    // To subtract a mask of 0xFF is to add 1.
    let (n0, m0) = nearer(p1, p0, q0, q1, (tc0 & on).wrapping_sub(ap).wrapping_sub(aq));
    let middle = ((p0 as u16).wrapping_add(q0 as u16).wrapping_add(1) >> 1) as u8;
    [between(p2, middle, p1, tc0 & ap), n0, m0, between(q2, middle, q1, tc0 & aq)]
}

/// p0 to p2 with bS 4 if the samples on both sides are close to each other.
/// For q0 to q2 the two sides change places.
#[inline(always)]
fn smoothed([p3, p2, p1, p0, q0, q1]: [u8; 6]) -> [u8; 3] {
    let (p3, p2, p1, p0, q0, q1) = (p3 as u16, p2 as u16, p1 as u16, p0 as u16, q0 as u16, q1 as u16);
    let sum = p1.wrapping_add(p0).wrapping_add(q0);
    let n0 = sum.wrapping_mul(2).wrapping_add(p2).wrapping_add(q1).wrapping_add(4) >> 3;
    let n1 = sum.wrapping_add(p2).wrapping_add(2) >> 2;
    let n2 = sum.wrapping_add(p2.wrapping_mul(3)).wrapping_add(p3.wrapping_mul(2)).wrapping_add(4) >> 3;
    [n0 as u8, n1 as u8, n2 as u8]
}

/// p0 with bS 4 otherwise, and for chroma always.
#[inline(always)]
fn blunted(p1: u8, p0: u8, q1: u8) -> u8 {
    ((p1 as u16).wrapping_mul(2).wrapping_add(p0 as u16).wrapping_add(q1 as u16).wrapping_add(2) >> 2) as u8
}

/// A line of luma with bS 4: p3 to q3 become p2 to q2.
#[inline(always)]
fn luma_strong([p3, p2, p1, p0, q0, q1, q2, q3]: [u8; 8], alpha: u8, beta: u8) -> [u8; 6] {
    let on = filtered(p1, p0, q0, q1, alpha, beta);
    let close = on & mask(p0.abs_diff(q0) < (alpha >> 2).wrapping_add(2));
    let ap = close & mask(p2.abs_diff(p0) < beta);
    let aq = close & mask(q2.abs_diff(q0) < beta);
    let [n0, n1, n2] = smoothed([p3, p2, p1, p0, q0, q1]);
    let [m0, m1, m2] = smoothed([q3, q2, q1, q0, p0, p1]);
    [
        pick(ap, n2, p2),
        pick(ap, n1, p1),
        pick(on, pick(ap, n0, blunted(p1, p0, q1)), p0),
        pick(on, pick(aq, m0, blunted(q1, q0, p1)), q0),
        pick(aq, m1, q1),
        pick(aq, m2, q2),
    ]
}

/// A line of chroma with bS below 4: p1 to q1 become p0 and q0.
#[inline(always)]
fn chroma_normal([p1, p0, q0, q1]: [u8; 4], alpha: u8, beta: u8, tc0: u8, on: u8) -> [u8; 2] {
    let on = on & filtered(p1, p0, q0, q1, alpha, beta);
    let (n0, m0) = nearer(p1, p0, q0, q1, tc0.wrapping_add(1) & on);
    [n0, m0]
}

/// A line of chroma with bS 4.
#[inline(always)]
fn chroma_strong([p1, p0, q0, q1]: [u8; 4], alpha: u8, beta: u8) -> [u8; 2] {
    let on = filtered(p1, p0, q0, q1, alpha, beta);
    [pick(on, blunted(p1, p0, q1), p0), pick(on, blunted(q1, q0, p1), q0)]
}

// ---- Sixteen lines at once ----

/// Two halves of eight lines each.
#[inline(always)]
fn halves(a: [u8; 8], b: [u8; 8]) -> Lines {
    (u64::from_le_bytes(a) as u128 | (u64::from_le_bytes(b) as u128) << 64).to_le_bytes()
}

/// Four lines for each value.
#[inline(always)]
fn four_each(v: [u8; 4]) -> Lines {
    let four = |a: u8, b: u8| (a as u64 * 0x0101_0101 | b as u64 * 0x0101_0101_0000_0000).to_le_bytes();
    halves(four(v[0], v[1]), four(v[2], v[3]))
}

/// Two lines for each value.
#[inline(always)]
fn two_each(v: [u8; 4]) -> [u8; 8] {
    [v[0], v[0], v[1], v[1], v[2], v[2], v[3], v[3]]
}

/// Filters p1 to q1 of a luma edge with bS below 4.
#[inline(always)]
fn luma_normal16(s: &mut [Lines; 6], bs: [u8; 4], th: Thresholds) {
    let tc0 = four_each(bs.map(|b| th.tc0[b as usize & 3]));
    let on = four_each(bs.map(|b| mask(b != 0)));
    let [p2, p1, p0, q0, q1, q2] = s;
    for i in 0..16 {
        let line = [p2[i], p1[i], p0[i], q0[i], q1[i], q2[i]];
        [p1[i], p0[i], q0[i], q1[i]] = luma_normal(line, th.alpha, th.beta, tc0[i], on[i]);
    }
}

/// Filters p2 to q2 of a luma edge with bS 4.
#[inline(always)]
fn luma_strong16(s: &mut [Lines; 8], th: Thresholds) {
    let [p3, p2, p1, p0, q0, q1, q2, q3] = s;
    for i in 0..16 {
        let line = [p3[i], p2[i], p1[i], p0[i], q0[i], q1[i], q2[i], q3[i]];
        [p2[i], p1[i], p0[i], q0[i], q1[i], q2[i]] = luma_strong(line, th.alpha, th.beta);
    }
}

/// Filters p0 and q0 of a chroma edge, eight lines of Cb and then eight of Cr.
#[inline(always)]
fn chroma16(s: &mut [Lines; 4], bs: [u8; 4], [cb, cr]: [Thresholds; 2]) {
    let alpha = halves([cb.alpha; 8], [cr.alpha; 8]);
    let beta = halves([cb.beta; 8], [cr.beta; 8]);
    let [p1, p0, q0, q1] = s;
    if bs[0] == 4 {
        for i in 0..16 {
            [p0[i], q0[i]] = chroma_strong([p1[i], p0[i], q0[i], q1[i]], alpha[i], beta[i]);
        }
    } else {
        let tc0 = |th: Thresholds| two_each(bs.map(|b| th.tc0[b as usize & 3]));
        let tc0 = halves(tc0(cb), tc0(cr));
        let on = two_each(bs.map(|b| mask(b != 0)));
        let on = halves(on, on);
        for i in 0..16 {
            [p0[i], q0[i]] = chroma_normal([p1[i], p0[i], q0[i], q1[i]], alpha[i], beta[i], tc0[i], on[i]);
        }
    }
}

// ---- The edges of a macroblock ----

/// Interleaves the two halves: the first sample, the first one of the second
/// half, the second sample, and so on. In four steps sixteen lines, one behind
/// the other, become columns of sixteen samples. Two columns become lines
/// again in one step, four in two, and eight in three.
#[inline(always)]
fn interleaved<const N: usize>(from: [u8; N]) -> [u8; N] {
    let mut to = [0; N];
    let (a, b) = from.split_at(N / 2);
    for (pair, (a, b)) in to.chunks_exact_mut(2).zip(a.iter().zip(b)) {
        pair[0] = *a;
        pair[1] = *b;
    }
    to
}

/// Copies the first `K` samples of each row of the plane until `to` is full.
#[inline(always)]
fn get<const K: usize>(plane: &[u8], w: usize, to: &mut [u8]) {
    for (to, from) in to.chunks_exact_mut(K).zip(plane.chunks(w)) {
        to.copy_from_slice(&from[..K]);
    }
}

/// Copies `K` samples to the start of each row of the plane until `from` ends.
#[inline(always)]
fn put<const K: usize>(plane: &mut [u8], w: usize, from: &[u8]) {
    for (from, to) in from.chunks_exact(K).zip(plane.chunks_mut(w)) {
        to[..K].copy_from_slice(from);
    }
}

/// `N` columns or rows of sixteen samples from `all`, without the first `skip`.
#[inline(always)]
fn sixteens<const N: usize>(all: &[u8], skip: usize) -> [Lines; N] {
    std::array::from_fn(|k| std::array::from_fn(|l| all[(skip + k) * 16 + l]))
}

/// Filters the luma edge above the sixteen samples from `at` on.
fn luma_edge_h(plane: &mut [u8], at: usize, w: usize, bs: [u8; 4], th: Thresholds) {
    if th.filter_nothing() {
        return;
    }
    if bs[0] == 4 {
        // The edge of an intra macroblock: all four strengths are 4.
        let mut s = [[0; 16]; 8];
        get::<16>(&plane[at - 4 * w..], w, s.as_flattened_mut());
        luma_strong16(&mut s, th);
        put::<16>(&mut plane[at - 3 * w..], w, s[1..7].as_flattened());
    } else {
        let mut s = [[0; 16]; 6];
        get::<16>(&plane[at - 3 * w..], w, s.as_flattened_mut());
        luma_normal16(&mut s, bs, th);
        put::<16>(&mut plane[at - 2 * w..], w, s[1..5].as_flattened());
    }
}

/// Filters the luma edge to the left of the sixteen samples from `at` down.
fn luma_edge_v(plane: &mut [u8], at: usize, w: usize, bs: [u8; 4], th: Thresholds) {
    if th.filter_nothing() {
        return;
    }
    let mut lines = [0; 128];
    get::<8>(&plane[at - 4..], w, &mut lines);
    let columns = interleaved(interleaved(interleaved(interleaved(lines))));
    if bs[0] == 4 {
        let mut s = sixteens::<8>(&columns, 0);
        luma_strong16(&mut s, th);
        let columns: [u8; 128] = std::array::from_fn(|i| s[i / 16][i % 16]);
        put::<8>(&mut plane[at - 4..], w, &interleaved(interleaved(interleaved(columns))));
    } else {
        let mut s = sixteens::<6>(&columns, 1);
        luma_normal16(&mut s, bs, th);
        let columns: [u8; 64] = std::array::from_fn(|i| s[1 + i / 16][i % 16]);
        put::<4>(&mut plane[at - 2..], w, &interleaved(interleaved(columns)));
    }
}

/// Filters the edge above the eight samples from `at` on, in Cb and in Cr.
fn chroma_edge_h(cb: &mut [u8], cr: &mut [u8], at: usize, w: usize, bs: [u8; 4], th: [Thresholds; 2]) {
    if th[0].filter_nothing() && th[1].filter_nothing() {
        return;
    }
    let mut s = [[0; 16]; 4];
    let above = (cb[at - 2 * w..].chunks(w)).zip(cr[at - 2 * w..].chunks(w));
    for (s, (cb, cr)) in s.iter_mut().zip(above) {
        s[..8].copy_from_slice(&cb[..8]);
        s[8..].copy_from_slice(&cr[..8]);
    }
    chroma16(&mut s, bs, th);
    let above = (cb[at - w..].chunks_mut(w)).zip(cr[at - w..].chunks_mut(w));
    for (s, (cb, cr)) in s[1..3].iter().zip(above) {
        cb[..8].copy_from_slice(&s[..8]);
        cr[..8].copy_from_slice(&s[8..]);
    }
}

/// Filters the edge to the left of the eight samples from `at` down, in Cb and
/// in Cr.
fn chroma_edge_v(cb: &mut [u8], cr: &mut [u8], at: usize, w: usize, bs: [u8; 4], th: [Thresholds; 2]) {
    if th[0].filter_nothing() && th[1].filter_nothing() {
        return;
    }
    let mut lines = [0; 64];
    get::<4>(&cb[at - 2..], w, &mut lines[..32]);
    get::<4>(&cr[at - 2..], w, &mut lines[32..]);
    let columns = interleaved(interleaved(interleaved(interleaved(lines))));
    let mut s = sixteens::<4>(&columns, 0);
    chroma16(&mut s, bs, th);
    let columns: [u8; 32] = std::array::from_fn(|i| s[1 + i / 16][i % 16]);
    let lines = interleaved(columns);
    put::<2>(&mut cb[at - 1..], w, &lines[..16]);
    put::<2>(&mut cr[at - 1..], w, &lines[16..]);
}

// ---- Boundary strengths (§8.7.2.1) ----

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
    /// QP_Y as used by the filter, 0 for I_PCM (§8.7.2.2), and the QP_C of Cb
    /// and of Cr that belongs to it.
    qp: [i32; 3],
    /// For each 4x4 luma block 2 if it, or the 8x8 block that contains it
    /// when the macroblock uses the 8x8 transform, has non-zero transform
    /// coefficients, otherwise 0.
    coded: [u8; 16],
}

impl MbParam {
    const ABSENT: MbParam =
        MbParam { present: false, inter: false, t8x8: false, uniform: false, slice: 0, qp: [0; 3], coded: [0; 16] };

    fn new(m: &MbInfo, chroma_offsets: [i32; 2]) -> MbParam {
        let qp = if m.kind == MbKind::IPcm { 0 } else { m.qp };
        let qp_c = |offset: i32| QP_C_MAP[(qp + offset).clamp(0, 51) as usize];
        let inter = m.kind == MbKind::Inter;
        let mut coded = m.tc_luma.map(|total| total > 0);
        if m.use_8x8 {
            let any = |b: usize| coded[b] | coded[b + 1] | coded[b + 4] | coded[b + 5];
            coded = four_blocks_each([any(0), any(2), any(8), any(10)]);
        }
        MbParam {
            present: m.present,
            inter,
            t8x8: m.use_8x8,
            uniform: inter
                && m.mv[0] == [m.mv[0][0]; 16]
                && m.mv[1] == [m.mv[1][0]; 16]
                && m.ref_id[0] == [m.ref_id[0][0]; 4]
                && m.ref_id[1] == [m.ref_id[1][0]; 4],
            slice: m.slice_id,
            qp: [qp, qp_c(chroma_offsets[0]), qp_c(chroma_offsets[1])],
            coded: coded.map(|c| (c as u8) << 1),
        }
    }
}

/// The values of the four 8x8 blocks for the sixteen 4x4 blocks.
fn four_blocks_each<T: Copy>([a, b, c, d]: [T; 4]) -> [T; 16] {
    [a, a, b, b, a, a, b, b, c, c, d, d, c, c, d, d]
}

/// For each block the value of the one on its left, or of the one above it if
/// `UP`. In the first column, or row, it is a block of the macroblock beside.
#[inline(always)]
fn beside<const UP: bool, T: Copy>(own: &[T; 16], other: &[T; 16]) -> [T; 16] {
    std::array::from_fn(|b| match (UP, outer::<UP>(b)) {
        (false, true) => other[b + 3],
        (false, false) => own[b - 1],
        (true, true) => other[b + 12],
        (true, false) => own[b - 4],
    })
}

/// Whether the block lies in the first column, or in the first row if `UP`.
#[inline(always)]
fn outer<const UP: bool>(block: usize) -> bool {
    if UP { block < 4 } else { block % 4 == 0 }
}

/// Four quarter-frame samples equal two quarter-field samples vertically.
#[inline(always)]
fn near<const FIELD: bool>(a: [i16; 2], b: [i16; 2]) -> bool {
    (a[0].abs_diff(b[0]) < 4) & (a[1].abs_diff(b[1]) < if FIELD { 2 } else { 4 })
}

/// The motion test of §8.7.2.1 for two blocks with the pictures and motion
/// vectors of both lists: true if they use different pictures or a different
/// number of motion vectors, or if the motion vectors for the same picture are
/// not near each other. Which list a picture is addressed through does not
/// matter. For a list that is not used the picture is -1 and the vector zero,
/// so that it needs no case of its own.
#[inline(always)]
fn differs<const FIELD: bool>(p: [(i32, [i16; 2]); 2], q: [(i32, [i16; 2]); 2]) -> bool {
    let same = |a: (i32, [i16; 2]), b: (i32, [i16; 2])| (a.0 == b.0) & near::<FIELD>(a.1, b.1);
    !((same(p[0], q[0]) & same(p[1], q[1])) | (same(p[0], q[1]) & same(p[1], q[0])))
}

/// `differs` for each block and the one on its left, or above it if `UP`.
#[inline(always)]
fn moved<const UP: bool, const FIELD: bool>(q: &MbInfo, p: &MbInfo) -> [u8; 16] {
    const NONE: [i32; 4] = [-1; 4];
    let of = |l: usize| {
        let picture = four_blocks_each(q.ref_id[l]);
        let other = beside::<UP, _>(&picture, &four_blocks_each(p.ref_id[l]));
        (picture, other, beside::<UP, _>(&q.mv[l], &p.mv[l]))
    };
    let (q0, p0, m0) = of(0);
    if q.ref_id[1] == NONE && p.ref_id[1] == NONE {
        return std::array::from_fn(|b| !((q0[b] == p0[b]) & near::<FIELD>(q.mv[0][b], m0[b])) as u8);
    }
    let (q1, p1, m1) = of(1);
    std::array::from_fn(|b| {
        differs::<FIELD>([(p0[b], m0[b]), (p1[b], m1[b])], [(q0[b], q.mv[0][b]), (q1[b], q.mv[1][b])]) as u8
    })
}

/// For each 4x4 luma block of a macroblock the strength of the edge on its
/// left, or above it if `UP`. `other` is the macroblock on that side, or none
/// if the edge between the two is not filtered.
#[inline(always)]
fn strengths<const UP: bool, const FIELD: bool>(q: &MbInfo, cur: &MbParam, other: Option<(&MbInfo, &MbParam)>) -> [u8; 16] {
    let inside = if cur.inter {
        // The macroblock itself stands in for one without motion: the edge
        // to that one has a fixed strength.
        let (p, param) = other.filter(|o| o.1.inter).unwrap_or((q, cur));
        let coded = beside::<UP, _>(&cur.coded, &param.coded);
        let moved = if cur.uniform && param.uniform {
            let first = |m: &MbInfo| [(m.ref_id[0][0], m.mv[0][0]), (m.ref_id[1][0], m.mv[1][0])];
            let v = differs::<FIELD>(first(p), first(q)) as u8;
            std::array::from_fn(|b| if outer::<UP>(b) { v } else { 0 })
        } else {
            moved::<UP, FIELD>(q, p)
        };
        std::array::from_fn(|b| (cur.coded[b] | coded[b]).max(moved[b]))
    } else {
        [3; 16]
    };
    match other {
        Some((_, param)) if cur.inter && param.inter => inside,
        _ => {
            let edge = if other.is_none() { 0 } else if FIELD && UP { 3 } else { 4 };
            std::array::from_fn(|b| if outer::<UP>(b) { edge } else { inside[b] })
        }
    }
}

// ---- The picture ----

/// What the filter needs from the row of macroblocks above.
pub struct Above(Vec<MbParam>);

impl Above {
    pub fn new(width_mbs: usize) -> Above {
        Above(vec![MbParam::ABSENT; width_mbs])
    }
}

/// Filter row `y` of the macroblocks. The rows above must have been filtered,
/// and the row below must have been reconstructed, because its intra prediction
/// uses samples from before the filter (§8.3). The row below can still change
/// the last three rows of luma samples, and the last one of chroma samples.
pub fn deblock_row(dec: &mut Decoder, y: usize) -> R<()> {
    if dec.field_mb { filter_row::<true>(dec, y) } else { filter_row::<false>(dec, y) }
}

fn filter_row<const FIELD: bool>(dec: &mut Decoder, y: usize) -> R<()> {
    let Picture { width_mbs, luma_w, luma, cb, cr, mbs, .. } = &mut dec.pic;
    let (width_mbs, w) = (*width_mbs as usize, *luma_w);
    let Above(above) = &mut dec.deblock_above;
    let mut left = MbParam::ABSENT;
    for x in 0..width_mbs {
        let i = y * width_mbs + x;
        let q = &mbs[i];
        let Some(slice) = dec.slice_deblock.get(q.slice_id as usize) else {
            return Err(crate::io_err("backend_failure", "deblocking: slice parameters missing"));
        };
        let cur = MbParam::new(q, slice.chroma_offsets);
        let beside = std::mem::replace(&mut left, cur);
        let top = std::mem::replace(&mut above[x], cur);
        if slice.idc == 1 {
            continue;
        }
        let filtered = |p: &MbParam| p.present && !(slice.idc == 2 && p.slice != cur.slice);
        let beside = if x > 0 && filtered(&beside) { Some((&mbs[i - 1], &beside)) } else { None };
        let top = if filtered(&top) { Some((&mbs[i - width_mbs], &top)) } else { None };

        // QP and strengths do not change while the macroblock is filtered.
        let on_the_left = strengths::<false, FIELD>(q, &cur, beside);
        let upper = strengths::<true, FIELD>(q, &cur, top);
        let thresholds = |other: Option<(&MbInfo, &MbParam)>, k: usize, plane: usize| {
            let qp = match other {
                Some((_, p)) if k == 0 => p.qp[plane],
                _ => cur.qp[plane],
            };
            Thresholds::new(qp, cur.qp[plane], slice.alpha_c0_offset, slice.beta_offset)
        };
        let chroma_thresholds = |other, k| [thresholds(other, k, 1), thresholds(other, k, 2)];
        let left_of = |k: usize| [on_the_left[k], on_the_left[4 + k], on_the_left[8 + k], on_the_left[12 + k]];
        let above_of = |k: usize| [upper[4 * k], upper[4 * k + 1], upper[4 * k + 2], upper[4 * k + 3]];
        // Edges inside an 8x8 transform block are not filtered (§8.7).
        let step = if cur.t8x8 { 2 } else { 1 };

        let at = y * 16 * w + x * 16;
        for k in (0..4).step_by(step) {
            if left_of(k) != [0; 4] {
                luma_edge_v(luma, at + 4 * k, w, left_of(k), thresholds(beside, k, 0));
            }
        }
        for k in (0..4).step_by(step) {
            if above_of(k) != [0; 4] {
                luma_edge_h(luma, at + 4 * k * w, w, above_of(k), thresholds(top, k, 0));
            }
        }
        if cb.is_empty() {
            continue;
        }
        // Chroma has one edge inside, with the strengths of luma edge 2.
        let (at, w) = (y * 8 * (w / 2) + x * 8, w / 2);
        for k in [0, 2] {
            if left_of(k) != [0; 4] {
                chroma_edge_v(cb, cr, at + 2 * k, w, left_of(k), chroma_thresholds(beside, k));
            }
        }
        for k in [0, 2] {
            if above_of(k) != [0; 4] {
                chroma_edge_h(cb, cr, at + 2 * k * w, w, above_of(k), chroma_thresholds(top, k));
            }
        }
    }
    Ok(())
}

// ---- Macroblock-adaptive frame/field filtering (§8.7) ----

/// Mixed boundaries between two inter blocks always have bS at least one.
/// The strong intra filter is only used on vertical mixed boundaries.
fn mixed_strength(p: &MbParam, pi: usize, q: &MbParam, qi: usize, vertical: bool) -> u8 {
    if !p.inter || !q.inter { return if vertical { 4 } else { 3 }; }
    (p.coded[pi] | q.coded[qi]).max(1)
}

struct PairSamples<'a> {
    y: &'a mut [u8],
    cb: &'a mut [u8],
    cr: &'a mut [u8],
    /// First luma and chroma sample, and luma stride in the current view.
    at: usize,
    uv: usize,
    stride: usize,
}

impl PairSamples<'_> {
    /// The left neighbour can change halfway down a field macroblock,
    /// or on every line of a frame macroblock. Use the original field
    /// parity for chroma as well (§8.7.2).
    fn mixed_left(&mut self, cur: &MbParam, left: &[MbParam; 2], field: bool, bottom: usize,
                  limits: &impl Fn(&MbParam) -> [Thresholds; 3]) {
        let th = left.map(|p| limits(&p));
        let line = |row: usize| {
            let (which, y) = if field {
                (row / 8, 2 * (row % 8) + bottom)
            } else {
                (row % 2, 8 * bottom + row / 2)
            };
            let bs = mixed_strength(&left[which], y / 4 * 4 + 3, cur, row / 4 * 4, true);
            (bs, th[which])
        };
        for r in 0..16 {
            let (bs, [t, ..]) = line(r);
            let at = self.at + r * self.stride;
            if bs == 4 {
                let v = std::array::from_fn(|i| self.y[at - 4 + i]);
                self.y[at - 3..at + 3].copy_from_slice(&luma_strong(v, t.alpha, t.beta));
            } else {
                let v = std::array::from_fn(|i| self.y[at - 3 + i]);
                self.y[at - 2..at + 2].copy_from_slice(&luma_normal(v, t.alpha, t.beta, t.tc0[bs as usize], 255));
            }
        }
        if self.cb.is_empty() { return; }
        for r in 0..8 {
            let (bs, [_, u, v]) = line(if field { 2 * r } else { 4 * (r / 2) + r % 2 });
            let at = self.uv + r * (self.stride / 2);
            for (plane, t) in [(&mut self.cb, u), (&mut self.cr, v)] {
                let s = std::array::from_fn(|i| plane[at - 2 + i]);
                let out = if bs == 4 { chroma_strong(s, t.alpha, t.beta) }
                    else { chroma_normal(s, t.alpha, t.beta, t.tc0[bs as usize], 255) };
                plane[at - 1..at + 1].copy_from_slice(&out);
            }
        }
    }

    fn horizontal(&mut self, offset: usize, chroma: Option<usize>, stride: usize, bs: [u8; 4], th: [Thresholds; 3]) {
        if bs == [0; 4] { return; }
        luma_edge_h(self.y, self.at + offset, stride, bs, th[0]);
        if let Some(at) = chroma.filter(|_| !self.cb.is_empty()) {
            chroma_edge_h(self.cb, self.cr, self.uv + at, stride / 2, bs, [th[1], th[2]]);
        }
    }
}

/// The macroblock array is in raster order. Visit the top and bottom
/// macroblock of each pair in decoding order, after weaving both fields.
pub(super) fn deblock_pairs(dec: &mut Decoder, flags: &[bool], row: usize) -> R<()> {
    let Picture { width_mbs, luma_w, luma, cb, cr, mbs, .. } = &mut dec.pic;
    let (cols, w) = (*width_mbs as usize, *luma_w);
    let slice = |i: usize| dec.slice_deblock.get(mbs[i].slice_id as usize)
        .ok_or_else(|| crate::io_err("backend_failure", "deblocking: slice parameters missing"));
    let param = |i: usize| -> R<_> { Ok(MbParam::new(&mbs[i], slice(i)?.chroma_offsets)) };
    for (pair, &field) in flags.iter().enumerate().skip(row*cols).take(cols) {
        let (x, y) = (pair % cols, pair / cols);
        let start = 2 * y * cols + x;
        for bottom in 0..2 {
            let i = start + bottom * cols;
            let q = &mbs[i];
            let s = slice(i)?;
            if s.idc == 1 { continue; }
            let cur = param(i)?;
            let allowed = |p: usize| mbs[p].present && (s.idc != 2 || mbs[p].slice_id == cur.slice);
            let limits = |p: &MbParam| std::array::from_fn(|k| {
                Thresholds::new(p.qp[k], cur.qp[k], s.alpha_c0_offset, s.beta_offset)
            });
            let inner = limits(&cur);
            let row = |n| 2 * y * n + if field { bottom } else { bottom * n };
            let stride = if field { 2 * w } else { w };
            let mut samples = PairSamples {
                y: luma, cb, cr, stride, at: row(16) * w + x * 16, uv: row(8) * (w / 2) + x * 8,
            };
            let step = if cur.t8x8 { 2 } else { 1 };
            let left = x > 0 && allowed(i - 1);
            let mixed = left && flags[pair - 1] != field;
            if mixed {
                let p = [param(start - 1)?, param(start - 1 + cols)?];
                samples.mixed_left(&cur, &p, field, bottom, &limits);
            }
            let p = if left && !mixed { Some((&mbs[i - 1], param(i - 1)?)) } else { None };
            let beside = p.as_ref().map(|(mb, p)| (*mb, p));
            let vertical = if field { strengths::<false, true>(q, &cur, beside) }
                else { strengths::<false, false>(q, &cur, beside) };
            for k in (0..4).step_by(step) {
                let bs = std::array::from_fn(|j| vertical[j * 4 + k]);
                if bs == [0; 4] { continue; }
                let th = if k == 0 { beside.map_or(inner, |(_, p)| limits(p)) } else { inner };
                luma_edge_v(samples.y, samples.at + 4 * k, stride, bs, th[0]);
                if k % 2 == 0 && !samples.cb.is_empty() {
                    chroma_edge_v(samples.cb, samples.cr, samples.uv + 2 * k, stride / 2, bs, [th[1], th[2]]);
                }
            }

            let across_pair = field || bottom == 0;
            let mixed = across_pair && y > 0 && flags[pair - cols] != field;
            if mixed {
                // A frame below a field pair needs two passes. A field below
                // a frame pair visits only its own parity, at double stride.
                for parity in 0..if field { 1 } else { 2 } {
                    let prev = if field { start - cols } else { start - (2 - parity) * cols };
                    if !allowed(prev) { continue; }
                    let p = param(prev)?;
                    let bs = std::array::from_fn(|j| mixed_strength(&p, 12 + j, &cur, j, false));
                    samples.horizontal(parity * w, Some(parity * (w / 2)), 2 * w, bs, limits(&p));
                }
            }
            let p = if !mixed && (y > 0 || !across_pair) {
                let prev = i - if field { 2 * cols } else { cols };
                if allowed(prev) { Some((&mbs[prev], param(prev)?)) } else { None }
            } else { None };
            let top = p.as_ref().map(|(mb, p)| (*mb, p));
            let upper = if field { strengths::<true, true>(q, &cur, top) }
                else { strengths::<true, false>(q, &cur, top) };
            for k in (0..4).step_by(step) {
                let bs = std::array::from_fn(|j| upper[4 * k + j]);
                let th = if k == 0 { top.map_or(inner, |(_, p)| limits(p)) } else { inner };
                let chroma = (k % 2 == 0).then_some(k * stride);
                samples.horizontal(4 * k * stride, chroma, stride, bs, th);
            }
        }
    }
    Ok(())
}

/// The filters and the motion test as the standard words them, for the tests
/// and the proofs.
#[cfg(any(test, kani))]
mod exact {
    #[cfg(test)]
    use super::MbInfo;

    fn clip3(lo: i32, hi: i32, v: i32) -> i32 {
        v.max(lo).min(hi)
    }

    /// The samples p3 to q3 of a line of luma after the filter.
    pub fn luma(line: [u8; 8], bs: u8, alpha: u8, beta: u8, tc0: u8) -> [u8; 8] {
        let mut out = line;
        let [p3, p2, p1, p0, q0, q1, q2, q3] = line.map(|v| v as i32);
        let (alpha, beta, tc0) = (alpha as i32, beta as i32, tc0 as i32);
        if bs == 0 || (p0 - q0).abs() >= alpha || (p1 - p0).abs() >= beta || (q1 - q0).abs() >= beta {
            return out;
        }
        let ap = (p2 - p0).abs();
        let aq = (q2 - q0).abs();
        if bs < 4 {
            let tc = tc0 + (ap < beta) as i32 + (aq < beta) as i32;
            let delta = clip3(-tc, tc, (((q0 - p0) << 2) + (p1 - q1) + 4) >> 3);
            out[3] = clip3(0, 255, p0 + delta) as u8;
            out[4] = clip3(0, 255, q0 - delta) as u8;
            if ap < beta {
                out[2] = (p1 + clip3(-tc0, tc0, (p2 + ((p0 + q0 + 1) >> 1) - (p1 << 1)) >> 1)) as u8;
            }
            if aq < beta {
                out[5] = (q1 + clip3(-tc0, tc0, (q2 + ((p0 + q0 + 1) >> 1) - (q1 << 1)) >> 1)) as u8;
            }
            return out;
        }
        let close = (p0 - q0).abs() < (alpha >> 2) + 2;
        if ap < beta && close {
            out[3] = ((p2 + 2 * p1 + 2 * p0 + 2 * q0 + q1 + 4) >> 3) as u8;
            out[2] = ((p2 + p1 + p0 + q0 + 2) >> 2) as u8;
            out[1] = ((2 * p3 + 3 * p2 + p1 + p0 + q0 + 4) >> 3) as u8;
        } else {
            out[3] = ((2 * p1 + p0 + q1 + 2) >> 2) as u8;
        }
        if aq < beta && close {
            out[4] = ((p1 + 2 * p0 + 2 * q0 + 2 * q1 + q2 + 4) >> 3) as u8;
            out[5] = ((p0 + q0 + q1 + q2 + 2) >> 2) as u8;
            out[6] = ((2 * q3 + 3 * q2 + q1 + q0 + p0 + 4) >> 3) as u8;
        } else {
            out[4] = ((2 * q1 + q0 + p1 + 2) >> 2) as u8;
        }
        out
    }

    /// The samples p1 to q1 of a line of chroma after the filter.
    pub fn chroma(line: [u8; 4], bs: u8, alpha: u8, beta: u8, tc0: u8) -> [u8; 4] {
        let mut out = line;
        let [p1, p0, q0, q1] = line.map(|v| v as i32);
        let (alpha, beta) = (alpha as i32, beta as i32);
        if bs == 0 || (p0 - q0).abs() >= alpha || (p1 - p0).abs() >= beta || (q1 - q0).abs() >= beta {
            return out;
        }
        if bs < 4 {
            let tc = tc0 as i32 + 1;
            let delta = clip3(-tc, tc, (((q0 - p0) << 2) + (p1 - q1) + 4) >> 3);
            out[1] = clip3(0, 255, p0 + delta) as u8;
            out[2] = clip3(0, 255, q0 - delta) as u8;
        } else {
            out[1] = ((2 * p1 + p0 + q1 + 2) >> 2) as u8;
            out[2] = ((2 * q1 + q0 + p1 + 2) >> 2) as u8;
        }
        out
    }

    /// Whether the motion of two 4x4 luma blocks, given as (x, y), calls for
    /// bS 1.
    #[cfg(test)]
    pub fn motion_differs(p: &MbInfo, pb: (usize, usize), q: &MbInfo, qb: (usize, usize)) -> bool {
        let motion = |m: &MbInfo, b: (usize, usize)| -> Vec<(i32, [i16; 2])> {
            (0..2).map(|l| (m.ref_id[l][b.1 / 2 * 2 + b.0 / 2], m.mv[l][b.1 * 4 + b.0])).filter(|v| v.0 >= 0).collect()
        };
        let far = |a: [i16; 2], b: [i16; 2]| (0..2).any(|c| (a[c] as i32 - b[c] as i32).abs() >= 4);
        let (p, mut q) = (motion(p, pb), motion(q, qb));
        let pictures = |m: &[(i32, [i16; 2])]| {
            let mut ids: Vec<i32> = m.iter().map(|v| v.0).collect();
            ids.sort();
            ids
        };
        // "Different reference pictures or a different number of motion vectors"
        if pictures(&p) != pictures(&q) {
            return true;
        }
        let apart = |q: &[(i32, [i16; 2])]| p.iter().zip(q).any(|(p, q)| far(p.1, q.1));
        if p.len() == 2 && p[0].0 == p[1].0 {
            // "Two motion vectors for the same reference picture": both ways
            // to pair them have to fail.
            let as_they_are = apart(&q);
            q.reverse();
            return as_they_are && apart(&q);
        }
        if p[0].0 != q[0].0 {
            q.reverse();
        }
        apart(&q)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u32 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) as u32
        }
        fn below(&mut self, n: u32) -> u32 {
            self.next() % n
        }
    }

    const W: usize = 32;

    /// A 32x32 plane: either noise, or a smooth ramp with small steps so
    /// that the sample differences fall below the thresholds.
    fn plane(rng: &mut Rng) -> Vec<u8> {
        let smooth = rng.below(4) != 0;
        let base = rng.below(200) as i32 + 20;
        let spread = rng.below(12) as i32 + 1;
        (0..W * W)
            .map(|_| {
                if smooth {
                    (base + rng.below(spread as u32 * 2 + 1) as i32 - spread).clamp(0, 255) as u8
                } else {
                    rng.below(256) as u8
                }
            })
            .collect()
    }

    /// Filters an edge line by line: `along` and `across` are the steps from
    /// line to line and from sample to sample, `per` the lines for each bS,
    /// `N` the samples of a line.
    fn by_lines<const N: usize>(
        plane: &mut [u8],
        at: usize,
        (along, across): (usize, usize),
        per: usize,
        bs: [u8; 4],
        th: Thresholds,
        filter: fn([u8; N], u8, u8, u8, u8) -> [u8; N],
    ) {
        for l in 0..4 * per {
            let first = at + l * along - N / 2 * across;
            let line = std::array::from_fn(|k| plane[first + k * across]);
            let tc0 = if bs[l / per] < 4 { th.tc0[bs[l / per] as usize] } else { 0 };
            let out = filter(line, bs[l / per], th.alpha, th.beta, tc0);
            for k in 0..N {
                plane[first + k * across] = out[k];
            }
        }
    }

    /// The filters for a whole edge give the samples that the standard
    /// defines, and leave all others as they are, for every mix of strengths
    /// and over the whole range of the limits.
    #[test]
    fn edges_match_the_definition() {
        let mut rng = Rng(0x5eed_0001);
        let at = 8 * W + 8;
        for round in 0..20000 {
            let bs = if round % 8 == 0 { [4; 4] } else { std::array::from_fn(|_| rng.below(4) as u8) };
            let mut th = || {
                if round % 3 == 0 {
                    // Limits as the tables give them.
                    let qp = rng.below(52) as i32;
                    Thresholds::new(qp, qp, 0, 0)
                } else {
                    let tc0 = std::array::from_fn(|b| if b == 0 { 0 } else { rng.below(26) as u8 });
                    Thresholds { tc0, alpha: rng.below(256) as u8, beta: rng.below(19) as u8 }
                }
            };
            let th = [th(), th()];
            let src = [plane(&mut rng), plane(&mut rng)];
            for (along, across) in [(1, W), (W, 1)] {
                let mut want = src[0].clone();
                by_lines(&mut want, at, (along, across), 4, bs, th[0], exact::luma);
                let mut got = src[0].clone();
                if across == W {
                    luma_edge_h(&mut got, at, W, bs, th[0]);
                } else {
                    luma_edge_v(&mut got, at, W, bs, th[0]);
                }
                assert_eq!(want, got, "luma, across {across}, bs {bs:?}, limits {:?}", (th[0].alpha, th[0].beta, th[0].tc0));

                let mut want = src.clone();
                for (want, th) in want.iter_mut().zip(th) {
                    by_lines(want, at, (along, across), 2, bs, th, exact::chroma);
                }
                let [mut cb, mut cr] = src.clone();
                if across == W {
                    chroma_edge_h(&mut cb, &mut cr, at, W, bs, th);
                } else {
                    chroma_edge_v(&mut cb, &mut cr, at, W, bs, th);
                }
                assert_eq!(want, [cb, cr], "chroma, across {across}, bs {bs:?}");
            }
        }
    }

    /// A macroblock whose blocks often have the same motion as others.
    fn macroblock(rng: &mut Rng) -> MbInfo {
        let mut m = MbInfo { present: true, ..Default::default() };
        m.kind = [MbKind::Inter, MbKind::Inter, MbKind::Inter, MbKind::I16][rng.below(4) as usize];
        m.use_8x8 = rng.below(2) == 0;
        let few = rng.below(3) != 0;
        m.tc_luma = std::array::from_fn(|_| (!few && rng.below(6) == 0) as u8 * (1 + rng.below(16)) as u8);
        if m.kind != MbKind::Inter {
            return m;
        }
        let lists = 1 + rng.below(2);
        let one = rng.below(2) == 0;
        let mut quarter = [(-1, -1); 4];
        for q in 0..4 {
            let mut pick = |used: bool| if used { 7 + rng.below(2) as i32 } else { -1 };
            quarter[q] = if one && q > 0 {
                quarter[0]
            } else if lists == 1 {
                (pick(true), -1)
            } else {
                [(pick(true), pick(true)), (pick(true), -1), (-1, pick(true))][q % 3]
            };
        }
        let vector = [rng.below(5) as i16, rng.below(5) as i16 - 2];
        for l in 0..2 {
            m.ref_id[l] = quarter.map(|q| if l == 0 { q.0 } else { q.1 });
            for b in 0..16 {
                if m.ref_id[l][b / 8 * 2 + b % 4 / 2] >= 0 {
                    m.mv[l][b] = vector;
                    if !one {
                        m.mv[l][b][rng.below(2) as usize] += rng.below(7) as i16;
                    }
                }
            }
        }
        m
    }

    #[test]
    fn field_strengths_use_quarter_frame_units() {
        let intra = MbInfo::default();
        let p = MbParam::new(&intra, [0; 2]);
        let edge = Some((&intra, &p));
        assert_eq!(strengths::<true, true>(&intra, &p, edge), [3; 16]);
        assert_eq!(strengths::<false, true>(&intra, &p, edge)[0], 4);
        assert!(near::<true>([0, 0], [3, 1]));
        assert!(!near::<true>([0, 0], [3, 2]));
        assert!(near::<false>([0, 0], [3, 2]));
        let mut coded = MbParam { inter: true, ..p };
        coded.coded[4] = 2;
        assert_eq!(mixed_strength(&coded, 3, &coded, 0, true), 1);
        assert_eq!(mixed_strength(&coded, 3, &coded, 4, true), 2);
        assert_eq!(mixed_strength(&coded, 3, &p, 0, false), 3);
        assert_eq!(mixed_strength(&coded, 3, &p, 0, true), 4);
    }

    #[test]
    fn mixed_left_changes_neighbour_halfway_or_on_alternating_lines() {
        let cur = MbParam::new(&MbInfo::default(), [0; 2]);
        let left = [MbParam { qp: [40; 3], ..cur }, cur];
        let limits = |p: &MbParam| [Thresholds::new(p.qp[0], p.qp[0], 0, 0); 3];
        for field in [true, false] {
            let mut y = [0; 32 * 32];
            let mut cb = [0; 16 * 16];
            for row in y.as_chunks_mut::<32>().0 { row[16..].fill(8); }
            for row in cb.as_chunks_mut::<16>().0 { row[8..].fill(8); }
            let mut cr = cb;
            let stride = if field { 64 } else { 32 };
            let mut samples = PairSamples { y: &mut y, cb: &mut cb, cr: &mut cr, at: 16, uv: 8, stride };
            samples.mixed_left(&cur, &left, field, 0, &limits);
            for r in 0..16 {
                assert_eq!(y[r * stride + 15] != 0, if field { r < 8 } else { r % 2 == 0 });
            }
            for r in 0..8 {
                assert_eq!(cb[r * stride / 2 + 7] != 0, if field { r < 4 } else { r % 2 == 0 });
            }
            assert_eq!(cb, cr);
        }
    }

    /// Every edge has the strength that the standard defines, whatever kinds
    /// of macroblocks meet.
    #[test]
    fn strengths_match_the_definition() {
        let mut rng = Rng(0x5eed_0002);
        let mut seen = [0; 5];
        for _ in 0..60000 {
            let (q, p) = (macroblock(&mut rng), macroblock(&mut rng));
            let there = rng.below(5) != 0;
            let (cur, param) = (MbParam::new(&q, [0; 2]), MbParam::new(&p, [0; 2]));
            let other = if there { Some((&p, &param)) } else { None };
            let got = [strengths::<false, false>(&q, &cur, other), strengths::<true, false>(&q, &cur, other)];
            for (up, got) in [false, true].into_iter().zip(got) {
                for b in 0..16 {
                    let (x, y) = (b % 4, b / 4);
                    let edge = if up { y } else { x };
                    let (m, beside) = match (edge, up) {
                        (0, false) => (&p, (3, y)),
                        (0, true) => (&p, (x, 3)),
                        (_, false) => (&q, (x - 1, y)),
                        (_, true) => (&q, (x, y - 1)),
                    };
                    let coded = |m: &MbInfo, (x, y): (usize, usize)| {
                        (0..16).any(|b| {
                            let (bx, by) = (b % 4, b / 4);
                            let is_same = if m.use_8x8 { (bx / 2, by / 2) == (x / 2, y / 2) } else { (bx, by) == (x, y) };
                            is_same && m.tc_luma[b] > 0
                        })
                    };
                    let want = if edge == 0 && !there {
                        0
                    } else if m.kind != MbKind::Inter || q.kind != MbKind::Inter {
                        if edge == 0 { 4 } else { 3 }
                    } else if coded(m, beside) || coded(&q, (x, y)) {
                        2
                    } else {
                        exact::motion_differs(m, beside, &q, (x, y)) as u8
                    };
                    assert_eq!(got[b], want, "block {x} {y}, up {up}");
                    seen[want as usize] += 1;
                }
            }
        }
        assert!(seen.iter().all(|&n| n > 10000), "{seen:?}");
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// For all samples and all limits.
    #[kani::proof]
    fn luma_normal_is_the_filter_of_the_standard() {
        let line: [u8; 8] = kani::any();
        let (alpha, beta, tc0, bs): (u8, u8, u8, u8) = (kani::any(), kani::any(), kani::any(), kani::any());
        kani::assume(bs < 4 && tc0 <= 25);
        let [_, p2, p1, p0, q0, q1, q2, _] = line;
        let [n1, n0, m0, m1] = luma_normal([p2, p1, p0, q0, q1, q2], alpha, beta, tc0, mask(bs != 0));
        assert!(exact::luma(line, bs, alpha, beta, tc0) == [line[0], p2, n1, n0, m0, m1, q2, line[7]]);
    }

    /// For all samples and all limits.
    #[kani::proof]
    fn luma_strong_is_the_filter_of_the_standard() {
        let line: [u8; 8] = kani::any();
        let (alpha, beta): (u8, u8) = (kani::any(), kani::any());
        let [n2, n1, n0, m0, m1, m2] = luma_strong(line, alpha, beta);
        assert!(exact::luma(line, 4, alpha, beta, 0) == [line[0], n2, n1, n0, m0, m1, m2, line[7]]);
    }

    /// For all samples and all limits.
    #[kani::proof]
    fn chroma_filters_are_those_of_the_standard() {
        let line: [u8; 4] = kani::any();
        let (alpha, beta, tc0, bs): (u8, u8, u8, u8) = (kani::any(), kani::any(), kani::any(), kani::any());
        kani::assume(bs < 4 && tc0 <= 25);
        let [n0, m0] = chroma_normal(line, alpha, beta, tc0, mask(bs != 0));
        assert!(exact::chroma(line, bs, alpha, beta, tc0) == [line[0], n0, m0, line[3]]);
        let [n0, m0] = chroma_strong(line, alpha, beta);
        assert!(exact::chroma(line, 4, alpha, beta, 0) == [line[0], n0, m0, line[3]]);
    }
}
