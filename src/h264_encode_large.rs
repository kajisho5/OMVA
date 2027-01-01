//! The transform of 8x8 samples for the encoder: what it leaves of a block, in steps of
//! the quantisation, and a faster measure of how much that is.

use super::{mc, tables};

/// Differences of samples, or what a transform makes of them, row by row.
pub type Square = [[i16; 8]; 8];

/// 2^33 by the step of each position in the order of the scan, by QP % 6. They follow from
/// the factors of the decoder (§8.5.9) as those for 4x4 do: a row of the forward transform
/// times the same row of the inverse one is the square of the length of the row, and 32
/// times this is in `SIZES`.
const FACTORS: [[i32; 64]; 6] = {
    const SIZES: [i64; 8] = [256, 289, 160, 289, 256, 289, 160, 289];
    let mut factors = [[0; 64]; 6];
    let mut i = 0;
    while i < 6 * 64 {
        let (qm, at) = (i / 64, tables::ZIGZAG_8X8[i % 64]);
        let step = tables::LEVEL_SCALE_8X8[qm][at / 8][at % 8] as i64 * SIZES[at / 8] * SIZES[at % 8];
        factors[qm][i % 64] = (((1 << 34) / step + 1) / 2) as i32;
        i += 1;
    }
    factors
};

pub fn minus(source: &mc::Block<8>, other: &mc::Block<8>) -> Square {
    let mut out = [[0; 8]; 8];
    for (out, (a, b)) in out.iter_mut().zip(source.iter().zip(other)) {
        for (out, (a, b)) in out.iter_mut().zip(a.iter().zip(b)) {
            *out = *a as i16 - *b as i16;
        }
    }
    out
}

/// Rows become columns: three times, the two halves are dealt out in turn.
#[inline(always)]
fn turned(square: &Square) -> Square {
    let mut from = *square;
    for _ in 0..3 {
        let mut to = [[0; 8]; 8];
        for (pair, to) in to.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            for i in 0..8 {
                to[i / 4][i % 4 * 2] = from[pair][i];
                to[i / 4][i % 4 * 2 + 1] = from[4 + pair][i];
            }
        }
        from = to;
    }
    from
}

/// One pass over all columns. So one instruction works on eight of them.
#[inline(always)]
fn each_column(square: &Square, pass: impl Fn([i16; 8]) -> [i16; 8]) -> Square {
    let [a, b, c, d, e, f, g, h] = square;
    let mut out = [[0; 8]; 8];
    for i in 0..8 {
        let results = pass([a[i], b[i], c[i], d[i], e[i], f[i], g[i], h[i]]);
        for (row, result) in out.iter_mut().zip(results) {
            row[i] = result;
        }
    }
    out
}

/// One pass of the forward transform that belongs to §8.5.13. 16 bits are enough for the
/// second pass, which gets eight times a difference of two samples.
#[inline(always)]
fn forward_pass([a, b, c, d, e, f, g, h]: [i16; 8]) -> [i16; 8] {
    let plus = i16::wrapping_add;
    let minus = i16::wrapping_sub;
    let (s0, s1, s2, s3) = (plus(a, h), plus(b, g), plus(c, f), plus(d, e));
    let (d0, d1, d2, d3) = (minus(a, h), minus(b, g), minus(c, f), minus(d, e));
    let (e0, e1, e2, e3) = (plus(s0, s3), plus(s1, s2), minus(s0, s3), minus(s1, s2));
    let o0 = plus(plus(d1, d2), plus(d0, d0 >> 1));
    let o1 = minus(minus(d0, d3), plus(d2, d2 >> 1));
    let o2 = minus(plus(d0, d3), plus(d1, d1 >> 1));
    let o3 = plus(minus(d1, d2), plus(d3, d3 >> 1));
    [
        plus(e0, e1),
        plus(o0, o3 >> 2),
        plus(e2, e3 >> 1),
        plus(o1, o2 >> 2),
        minus(e0, e1),
        minus(o2, o1 >> 2),
        minus(e2 >> 1, e3),
        minus(o0 >> 2, o3),
    ]
}

/// The transform, both across and down.
#[inline(always)]
fn forward(differences: &Square) -> Square {
    turned(&each_column(&turned(&each_column(differences, forward_pass)), forward_pass))
}

/// The coefficients of a block in the order of the scan, in 1 / 256 of a step.
#[inline(never)]
pub fn values(differences: &Square, qp: i32) -> [i32; 64] {
    let coefficients = forward(differences);
    let coefficients = coefficients.as_flattened();
    let (factors, shift) = (&FACTORS[qp as usize % 6], super::shift(qp) - 8);
    let mut values = tables::ZIGZAG_8X8.map(|at| coefficients[at] as i32);
    for (value, factor) in values.iter_mut().zip(factors) {
        *value = value.wrapping_mul(*factor) >> shift;
    }
    values
}

/// One pass of the Hadamard transform, without its last step.
#[inline(always)]
fn hadamard_pass(v: [i16; 8]) -> [i16; 8] {
    let [a, b, c, d, e, f, g, h] = v;
    let (plus, minus) = (i16::wrapping_add, i16::wrapping_sub);
    let v = [plus(a, e), plus(b, f), plus(c, g), plus(d, h), minus(a, e), minus(b, f), minus(c, g), minus(d, h)];
    let [a, b, c, d, e, f, g, h] = v;
    [plus(a, c), plus(b, d), minus(a, c), minus(b, d), plus(e, g), plus(f, h), minus(e, g), minus(f, h)]
}

/// How much is left to encode of a block, as `left_over` says it of a block of 4x4: a
/// quarter of the sum of the magnitudes after a Hadamard transform, in the same units.
#[inline(never)]
pub fn left_over(differences: &Square) -> u32 {
    let columns = each_column(differences, |v| {
        let [a, b, c, d, e, f, g, h] = hadamard_pass(v);
        let (plus, minus) = (i16::wrapping_add, i16::wrapping_sub);
        [plus(a, b), minus(a, b), plus(c, d), minus(c, d), plus(e, f), minus(e, f), plus(g, h), minus(g, h)]
    });
    let rows = each_column(&turned(&columns), hadamard_pass);
    // |x + y| + |x - y| is twice the larger one of |x| and |y|.
    let mut sums = [0u32; 8];
    for [a, b] in rows.as_chunks().0 {
        for i in 0..8 {
            sums[i] += a[i].unsigned_abs().max(b[i].unsigned_abs()) as u32;
        }
    }
    sums.iter().sum::<u32>().div_ceil(2)
}

#[cfg(kani)]
mod proofs {
    use super::*;

    fn numbers(limit: i16) -> [i16; 8] {
        let numbers: [i16; 8] = kani::any();
        kani::assume(numbers.iter().all(|number| (-limit..=limit).contains(number)));
        numbers
    }

    /// Nothing leaves the 16 bits, in the second pass either.
    #[kani::proof]
    fn a_forward_pass_of_eight_is_exact() {
        let numbers = numbers(8 * 255);
        let [a, b, c, d, e, f, g, h] = numbers.map(i32::from);
        let (s0, s1, s2, s3) = (a + h, b + g, c + f, d + e);
        let (d0, d1, d2, d3) = (a - h, b - g, c - f, d - e);
        let o0 = d1 + d2 + d0 + (d0 >> 1);
        let o1 = d0 - d3 - d2 - (d2 >> 1);
        let o2 = d0 + d3 - d1 - (d1 >> 1);
        let o3 = d1 - d2 + d3 + (d3 >> 1);
        let expected = [
            s0 + s1 + s2 + s3,
            o0 + (o3 >> 2),
            s0 - s3 + ((s1 - s2) >> 1),
            o1 + (o2 >> 2),
            s0 + s3 - s1 - s2,
            o2 - (o1 >> 2),
            ((s0 - s3) >> 1) - (s1 - s2),
            (o0 >> 2) - o3,
        ];
        assert_eq!(forward_pass(numbers).map(i32::from), expected);
    }

    /// The first pass gives eight times a difference at most, and the second one, which
    /// gets that, never more than 16 bits hold.
    #[kani::proof]
    fn a_hadamard_pass_of_eight_is_exact() {
        let numbers = numbers(8 * 255);
        let n = numbers.map(i32::from);
        let expected: [i32; 8] = std::array::from_fn(|i| {
            let sign = |bit: usize| if i >> bit & 1 != 0 { -1 } else { 1 };
            let at = i & 1;
            n[at] + sign(1) * n[at + 2] + sign(2) * (n[at + 4] + sign(1) * n[at + 6])
        });
        assert_eq!(hadamard_pass(numbers).map(i32::from), expected);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_files::Random;

    /// Blocks with the greatest differences that there are, flat ones and noise.
    fn blocks(count: usize) -> impl Iterator<Item = Square> {
        let mut random = Random(21);
        (0..count).map(move |number| {
            let mut sample = || match number % 3 {
                0 => [-255, 255][random.below(2) as usize],
                1 => 90 - random.below(8) as i16,
                _ => random.below(511) as i16 - 255,
            };
            std::array::from_fn(|_| std::array::from_fn(|_| sample()))
        })
    }

    #[test]
    fn rows_become_columns() {
        let square = std::array::from_fn(|y| std::array::from_fn(|x| (8 * y + x) as i16));
        assert_eq!(turned(&square), std::array::from_fn(|y| std::array::from_fn(|x| (8 * x + y) as i16)));
    }

    /// The decoder makes the block again out of the values, if they are levels of a small
    /// step.
    #[test]
    fn the_decoder_undoes_the_transform() {
        use crate::h264::transform::{Coefficients, LevelScale, Quantiser};
        let scale = LevelScale::new(&crate::h264::ScalingLists { l4: [[16; 16]; 6], l8: [[16; 64]; 6] });
        for (number, block) in blocks(600).enumerate() {
            let qp = number as i32 % 12;
            let mut coefficients = Coefficients::new();
            let quantiser = Quantiser { qp: [qp; 3], inter: number % 2 == 0 };
            let mut scaled = coefficients.luma8(0, &scale, quantiser);
            for (scan, value) in values(&block, qp).into_iter().enumerate() {
                scaled.put(scan, (value + 128) >> 8);
            }
            assert!(scaled.finish().is_ok());
            coefficients.use_luma(0, true);
            // From a prediction that leaves room for the difference.
            let before: Vec<u8> = block.as_flattened().iter().map(|&wanted| if wanted < 0 { 255 } else { 0 }).collect();
            let mut after = before.clone();
            coefficients.add_luma8(0, &mut after, 0, 8);
            for ((&after, &before), &wanted) in after.iter().zip(&before).zip(block.as_flattened()) {
                assert!((after as i16 - before as i16 - wanted).abs() <= 2, "QP {qp}: {after} - {before}, {wanted}");
            }
        }
    }

    #[test]
    fn what_is_left_is_the_sum_of_a_hadamard_transform() {
        for block in blocks(600) {
            let sign = |a: usize, b: usize| if (a & b).count_ones() % 2 == 0 { 1 } else { -1 };
            let mut sum = 0;
            for (v, u) in (0..64).map(|i| (i / 8, i % 8)) {
                let part = (0..64).map(|i| block[i / 8][i % 8] as i32 * sign(i / 8, v) * sign(i % 8, u)).sum::<i32>();
                sum += part.unsigned_abs();
            }
            assert_eq!(left_over(&block), (sum + 2) / 4);
        }
    }

    /// The products in `values` fit 32 bits. A pass makes eight times the greatest number out
    /// of eight at most.
    #[test]
    fn products_fit() {
        // For each row of the transform, the numbers that give its greatest result.
        let most = (0..256).flat_map(|signs| forward_pass(std::array::from_fn(|i| if signs >> i & 1 != 0 { 2040 } else { -2040 })));
        assert_eq!(most.map(|value| value.unsigned_abs()).max(), Some(64 * 255));
        assert!(FACTORS.as_flattened().iter().all(|&factor| factor.checked_mul(64 * 255).is_some()));
    }
}
