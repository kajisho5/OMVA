//! H.264 §8.7. Edge strengths come from luma even in 4:4:4.
//! The transform size governs the spacing of full-resolution edges.
//! Only subsampled planes use chroma-style filtering (Eq. 8-450).

use super::tables::QP_C_MAP;
use super::{Decoder, MbInfo, MbKind, Picture};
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

#[derive(Clone, Copy)]
struct Thresholds {
    tc0: [i32; 4],
    alpha: i32,
    beta: i32,
    max: i32,
}

impl Thresholds {
    fn new(qp_p: i32, qp_q: i32, alpha_off: i32, beta_off: i32, shift: u32) -> Thresholds {
        let average = (qp_p + qp_q + 1) >> 1;
        let a = (average + alpha_off).clamp(0, 51) as usize;
        let b = (average + beta_off).clamp(0, 51) as usize;
        let scaled = |v: u8| i32::from(v) << shift;
        Thresholds {
            tc0: [0, scaled(TC0_TABLE[0][a]), scaled(TC0_TABLE[1][a]), scaled(TC0_TABLE[2][a])],
            alpha: scaled(ALPHA_TABLE[a]),
            beta: scaled(BETA_TABLE[b]),
            max: (256 << shift) - 1,
        }
    }
}

/// Filter a line across one edge. q0 is at `at`, p0 one step before it.
/// All expressions use the samples from before this line was filtered.
fn line(s: &mut [u16], at: usize, step: usize, bs: u8, t: Thresholds, chroma: bool) {
    if bs == 0 || t.alpha == 0 || t.beta == 0 { return; }
    let [p3, p2, p1, p0, q0, q1, q2, q3] = std::array::from_fn(|i| i32::from(s[at - 4 * step + i * step]));
    let d = (p0 - q0).abs();
    if d >= t.alpha || (p1 - p0).abs() >= t.beta || (q1 - q0).abs() >= t.beta { return; }
    let ap = !chroma && (p2 - p0).abs() < t.beta;
    let aq = !chroma && (q2 - q0).abs() < t.beta;
    if bs < 4 {
        // Only the table entry scales with bit depth (§8.7.2.3).
        let tc0 = t.tc0[bs as usize];
        let tc = tc0 + if chroma { 1 } else { i32::from(ap) + i32::from(aq) };
        let delta = ((4 * (q0 - p0) + p1 - q1 + 4) >> 3).clamp(-tc, tc);
        s[at - step] = (p0 + delta).clamp(0, t.max) as u16;
        s[at] = (q0 - delta).clamp(0, t.max) as u16;
        let mid = (p0 + q0 + 1) >> 1;
        if ap {
            s[at - 2 * step] = (p1 + ((p2 + mid - 2 * p1) >> 1).clamp(-tc0, tc0)) as u16;
        }
        if aq {
            s[at + step] = (q1 + ((q2 + mid - 2 * q1) >> 1).clamp(-tc0, tc0)) as u16;
        }
        return;
    }
    let smooth = d < (t.alpha >> 2) + 2;
    if ap && smooth {
        s[at - step] = ((p2 + 2 * p1 + 2 * p0 + 2 * q0 + q1 + 4) >> 3) as u16;
        s[at - 2 * step] = ((p2 + p1 + p0 + q0 + 2) >> 2) as u16;
        s[at - 3 * step] = ((2 * p3 + 3 * p2 + p1 + p0 + q0 + 4) >> 3) as u16;
    } else {
        s[at - step] = ((2 * p1 + p0 + q1 + 2) >> 2) as u16;
    }
    if aq && smooth {
        s[at] = ((q2 + 2 * q1 + 2 * q0 + 2 * p0 + p1 + 4) >> 3) as u16;
        s[at + step] = ((q2 + q1 + q0 + p0 + 2) >> 2) as u16;
        s[at + 2 * step] = ((2 * q3 + 3 * q2 + q1 + q0 + p0 + 4) >> 3) as u16;
    } else {
        s[at] = ((2 * q1 + q0 + p1 + 2) >> 2) as u16;
    }
}

struct Samples<'a> {
    data: &'a mut [u16],
    base: usize,
    stride: usize,
    sx: usize,
    sy: usize,
}

impl Samples<'_> {
    /// Strengths are indexed by 4x4 luma block. Only edges spaced
    /// four or more samples apart in this plane are eligible.
    fn edges(&mut self, up: bool, t8x8: bool, bs: [u8; 16], outer: Thresholds, inner: Thresholds) {
        let chroma = self.sx > 1;
        let (step, along, across_sub, along_sub) = if up {
            (self.stride, 1, self.sy, self.sx)
        } else {
            (1, self.stride, self.sx, self.sy)
        };
        let spacing = if !chroma && t8x8 { 2 } else { across_sub };
        for k in (0..4).step_by(spacing) {
            let t = if k == 0 { outer } else { inner };
            if t.alpha == 0 || t.beta == 0 { continue; }
            let at = self.base + 4 * k / across_sub * step;
            for j in 0..4 {
                let strength = bs[if up { k * 4 + j } else { j * 4 + k }];
                if strength == 0 { continue; }
                for pos in 4 * j / along_sub..4 * (j + 1) / along_sub {
                    line(self.data, at + pos * along, step, strength, t, chroma);
                }
            }
        }
    }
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

    fn new(m: &MbInfo, chroma_offsets: [i32; 2], depth_c: u32) -> MbParam {
        let qp = if m.kind == MbKind::IPcm { 0 } else { m.qp };
        let qp_c = |offset: i32| {
            let q = (qp + offset).clamp(-6 * depth_c as i32, 51);
            if q < 0 { q } else { QP_C_MAP[q as usize] }
        };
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
/// the last three rows of full-resolution samples.
pub fn deblock_row(dec: &mut Decoder, y: usize) -> R<()> {
    if dec.field_mb { filter_row::<true>(dec, y) } else { filter_row::<false>(dec, y) }
}

fn filter_row<const FIELD: bool>(dec: &mut Decoder, y: usize) -> R<()> {
    let depth_c = dec.sps.bit_depth_chroma_minus8;
    let depths = [dec.sps.bit_depth_luma_minus8, depth_c, depth_c];
    let sub = dec.sps.subsampling();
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
        let cur = MbParam::new(q, slice.chroma_offsets, depth_c);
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
        for (c, data) in [&mut luma[..], &mut cb[..], &mut cr[..]].into_iter().enumerate() {
            if data.is_empty() { continue; }
            let (sx, sy) = if c == 0 { (1, 1) } else { sub };
            let stride = w / sx;
            let base = y * (16 / sy) * stride + x * (16 / sx);
            let mut samples = Samples { data, base, stride, sx, sy };
            let limits = |p: &MbParam| {
                Thresholds::new(p.qp[c], cur.qp[c], slice.alpha_c0_offset, slice.beta_offset, depths[c])
            };
            let inner = limits(&cur);
            let outer = |other: Option<(&MbInfo, &MbParam)>| other.map_or(inner, |(_, p)| limits(p));
            samples.edges(false, cur.t8x8, on_the_left, outer(beside), inner);
            samples.edges(true, cur.t8x8, upper, outer(top), inner);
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

/// The macroblock array is in raster order. Visit the top and bottom
/// macroblock of each pair in decoding order, after weaving both fields.
pub(super) fn deblock_pairs(dec: &mut Decoder, flags: &[bool], row: usize) -> R<()> {
    let depth_c = dec.sps.bit_depth_chroma_minus8;
    let depths = [dec.sps.bit_depth_luma_minus8, depth_c, depth_c];
    let sub = dec.sps.subsampling();
    let Picture { width_mbs, luma_w, luma, cb, cr, mbs, .. } = &mut dec.pic;
    let (cols, w) = (*width_mbs as usize, *luma_w);
    let slice = |i: usize| dec.slice_deblock.get(mbs[i].slice_id as usize)
        .ok_or_else(|| crate::io_err("backend_failure", "deblocking: slice parameters missing"));
    let param = |i: usize| -> R<_> { Ok(MbParam::new(&mbs[i], slice(i)?.chroma_offsets, depth_c)) };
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
            let left = x > 0 && allowed(i - 1);
            let mixed_left = left && flags[pair - 1] != field;
            let p = if left && !mixed_left { Some((&mbs[i - 1], param(i - 1)?)) } else { None };
            let beside = p.as_ref().map(|(mb, p)| (*mb, p));
            let vertical = if field { strengths::<false, true>(q, &cur, beside) }
                else { strengths::<false, false>(q, &cur, beside) };
            let across_pair = field || bottom == 0;
            let mixed_top = across_pair && y > 0 && flags[pair - cols] != field;
            let p = if !mixed_top && (y > 0 || !across_pair) {
                let prev = i - if field { 2 * cols } else { cols };
                if allowed(prev) { Some((&mbs[prev], param(prev)?)) } else { None }
            } else { None };
            let top = p.as_ref().map(|(mb, p)| (*mb, p));
            let upper = if field { strengths::<true, true>(q, &cur, top) }
                else { strengths::<true, false>(q, &cur, top) };
            for (c, data) in [&mut luma[..], &mut cb[..], &mut cr[..]].into_iter().enumerate() {
                if data.is_empty() { continue; }
                let (sx, sy) = if c == 0 { (1, 1) } else { sub };
                let width = w / sx;
                let stride = if field { 2 * width } else { width };
                let row = 2 * y * (16 / sy) + if field { bottom } else { bottom * (16 / sy) };
                let base = row * width + x * (16 / sx);
                let mut samples = Samples { data, base, stride, sx, sy };
                let limits = |p: &MbParam| {
                    Thresholds::new(p.qp[c], cur.qp[c], s.alpha_c0_offset, s.beta_offset, depths[c])
                };
                let inner = limits(&cur);
                let outer = |other: Option<(&MbInfo, &MbParam)>| other.map_or(inner, |(_, p)| limits(p));

                if mixed_left {
                    let left = [param(start - 1)?, param(start - 1 + cols)?];
                    let t = left.map(|p| limits(&p));
                    // The bS lookup uses the luma row in the same field
                    // as the chroma sample, preserving its parity (§8.7.2).
                    for r in 0..16 / sy {
                        let row = if field { sy * r } else { 2 * sy * (r / 2) + r % 2 };
                        let (which, py) = if field {
                            (row / 8, 2 * (row % 8) + bottom)
                        } else {
                            (row % 2, 8 * bottom + row / 2)
                        };
                        let bs = mixed_strength(&left[which], py / 4 * 4 + 3, &cur, row / 4 * 4, true);
                        line(samples.data, base + r * stride, 1, bs, t[which], sx > 1);
                    }
                }
                samples.edges(false, cur.t8x8, vertical, outer(beside), inner);
                if mixed_top {
                    // A frame below a field pair needs two passes. A field
                    // below a frame pair visits only its own parity.
                    for parity in 0..if field { 1 } else { 2 } {
                        let prev = if field { start - cols } else { start - (2 - parity) * cols };
                        if !allowed(prev) { continue; }
                        let p = param(prev)?;
                        let t = limits(&p);
                        for col in 0..16 / sx {
                            let j = col * sx / 4;
                            let bs = mixed_strength(&p, 12 + j, &cur, j, false);
                            line(samples.data, base + parity * width + col, 2 * width, bs, t, sx > 1);
                        }
                    }
                }
                samples.edges(true, cur.t8x8, upper, outer(top), inner);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_scales_but_increment_does_not() {
        let t = Thresholds::new(51, 51, 0, 0, 6);
        assert_eq!(t.tc0[1], 13 * 64);
        let s = [8000, 8000, 8000, 8000, 12000, 12000, 12000, 12000];
        let mut full = s;
        line(&mut full, 4, 1, 1, t, false);
        assert_eq!(full, [8000, 8000, 8832, 8834, 11166, 11168, 12000, 12000]);
        let mut sub = s;
        line(&mut sub, 4, 1, 1, t, true);
        assert_eq!(sub, [8000, 8000, 8000, 8833, 11167, 12000, 12000, 12000]);
    }

    #[test]
    fn horizontal_four_by_four_edges_remain_in_422() {
        let t = Thresholds::new(46, 46, 0, 0, 2);
        let mut bs = [0; 16];
        bs[4..8].fill(3);
        for sx in [1, 2] {
            let mut data = vec![600; 16 * 16 / sx];
            data[..4 * 16 / sx].fill(580);
            let mut view = Samples { data: &mut data, base: 0, stride: 16 / sx, sx, sy: 1 };
            view.edges(true, true, bs, t, t);
            let changed = data[4 * 16 / sx] < 600;
            assert_eq!(changed, sx == 2);
        }
    }
}
