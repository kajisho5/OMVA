//! Pictures of another size: separable, with a windowed low-pass that becomes
//! wider when the picture becomes smaller. Convert specification §5.2.

use crate::h264::ColorInfo;
use crate::math::sin_pi;
use crate::{PErr, R};
use std::f64::consts::PI;

/// The weights of a sample are integers with this sum, in 14 bits.
const ONE: f64 = 16384.0;

/// The reach of the filter, in samples of the smaller picture.
const REACH: f64 = 3.0;

/// The weight of a sample at this distance.
fn lanczos(x: f64) -> f64 {
    match x.abs() {
        0.0 => 1.0,
        x if x < REACH => REACH * sin_pi(x) * sin_pi(x / REACH) / (PI * PI * x * x),
        _ => 0.0,
    }
}

/// Which samples of a row or a column make up each sample of the new one.
struct Axis {
    from: usize,
    /// So many samples in a row take part each time. Those behind the last one have
    /// the weight 0.
    taps: usize,
    /// The first of them, for each new sample.
    first: Vec<u32>,
    weights: Vec<i16>,
}

impl Axis {
    /// `from` samples become `to`, in pictures that differ by the factor `ratio`. It is not
    /// `from / to` if an odd number of luma samples has one of colour for every two, and for
    /// the last. The first one lies `place` samples of luma
    /// behind the first of those, of which there is one every `step`. The number of
    /// samples that take part is a multiple of `together`. Of the new samples, the first
    /// one lies `new_place` behind that one of luma.
    fn new(from: usize, to: usize, ratio: f64, step: f64, (place, new_place): (f64, f64), together: usize) -> R<Axis> {
        let wide = ratio.max(1.0);
        let most = ((2.0 * REACH * wide).ceil() as usize + 1).min(from);
        let taps = most.next_multiple_of(together);
        let mut axis = Axis { from, taps, first: Vec::with_capacity(to), weights: Vec::with_capacity(to * taps) };
        let mut weights = vec![0.0; taps];
        for i in 0..to {
            // Where the new sample lies among the old ones.
            let at = (ratio * (step * i as f64 + new_place + 0.5) - place - 0.5) / step;
            let lowest = (at - REACH * wide).ceil() as i64;
            let first = lowest.clamp(0, (from - most) as i64);
            weights.fill(0.0);
            for k in lowest..=(at + REACH * wide).floor() as i64 {
                // Outside the picture, its first or last sample counts.
                let inside = k.clamp(0, from as i64 - 1);
                weights[(inside - first) as usize] += lanczos((k as f64 - at) / wide);
            }
            axis.first.push(first as u32);
            let whole: f64 = weights.iter().sum();
            // The differences of the rounded sums, so that the sum is right.
            let (mut sum, mut before, mut magnitude) = (0.0, 0.0, 0.0);
            for weight in &weights {
                sum += weight;
                let rounded = (ONE * (sum / whole) + 0.5).floor();
                axis.weights.push((rounded - before) as i16);
                magnitude += (rounded - before).abs();
                before = rounded;
            }
            // The sums of both passes rely on it.
            if before != ONE || magnitude > 2.0 * ONE {
                return Err(PErr::new("verification_failed", "internal_error", format!("no filter makes {to} samples of {from}")));
            }
        }
        Ok(axis)
    }
}

/// So many columns are calculated at once.
const COLUMNS: usize = 16;

/// The number of samples in a sum along a row is a multiple of this.
const TOGETHER: usize = 8;

/// The greatest magnitude of a value between the two passes: a sample of 255 with
/// 6 more bits, and weights whose magnitudes have the sum 2.
#[cfg(kani)]
const LARGEST: i32 = 32640;

/// A sum of products of a value and a weight, with one more of them. The operator
/// would look for an overflow each time, which takes longer than everything else.
/// There is none: `Axis::new` lets no weights through whose magnitudes have a larger
/// sum than 2 * `ONE`. The proof has the details.
#[inline(always)]
fn add(sum: i32, product: i32) -> i32 {
    sum.wrapping_add(product)
}

/// The value between the passes for a sum down a column, with 6 more bits than a
/// sample.
#[inline(always)]
fn value_of(sum: i32) -> i16 {
    (sum.wrapping_add(1 << 7) >> 8) as i16
}

/// The sample for a sum along a row.
#[inline(always)]
fn sample_of(sum: i32) -> u8 {
    (sum.wrapping_add(1 << 19) >> 20).clamp(0, 255) as u8
}

/// Some columns next to each other: the sums over the rows.
#[inline(always)]
fn down<'a, const N: usize>(rows: impl Iterator<Item = &'a [u8; N]>, weights: &[i16]) -> [i16; N] {
    let mut sums = [0; N];
    for (samples, &weight) in rows.zip(weights) {
        for i in 0..N {
            sums[i] = add(sums[i], samples[i] as i32 * weight as i32);
        }
    }
    sums.map(value_of)
}

/// A new row, which consists of the sums along the row `values`. `N` is the number of
/// values in each sum if it is known in advance, which makes the loop simpler, or 0.
fn across<const N: usize>(axis: &Axis, values: &[i16], scaled: &mut Vec<u8>) {
    let taps = if N > 0 { N } else { axis.taps };
    scaled.extend(axis.first.iter().zip(axis.weights.chunks_exact(taps)).map(|(&first, weights)| {
        let mut sum = 0;
        let values = &values[first as usize..][..taps];
        for (values, weights) in values.as_chunks::<TOGETHER>().0.iter().zip(weights.as_chunks::<TOGETHER>().0) {
            for i in 0..TOGETHER {
                sum = add(sum, values[i] as i32 * weights[i] as i32);
            }
        }
        sample_of(sum)
    }));
}

/// A plane of another size.
pub(crate) struct Plane {
    down: Axis,
    across: Axis,
}

impl Plane {
    /// The samples of one colour at every `places` of luma become those of 4:2:0, for a
    /// picture of this size. The new ones lie at `place`, and so do the old ones where
    /// there are no more of them.
    pub(crate) fn of_color((width, height): (u32, u32), places: (u32, u32), place: (f64, f64)) -> R<Plane> {
        let axis = |size: u32, every: u32, place: f64, together: usize| match every {
            2 => Axis::new(size.div_ceil(2) as usize, size.div_ceil(2) as usize, 1.0, 2.0, (place, place), together),
            // The new sample i lies at 2 i + place, which `Axis::new` states as 2 (i + p + 1/2) - 1/2.
            _ => Axis::new(size as usize, size.div_ceil(2) as usize, 2.0, 1.0, (0.0, (place - 0.5) / 2.0), together),
        };
        Ok(Plane { down: axis(height, places.1, place.1, 1)?, across: axis(width, places.0, place.0, TOGETHER)? })
    }

    /// `samples` has the rows one after the other, without gaps.
    pub(crate) fn scale(&self, samples: &[u8]) -> Vec<u8> {
        let width = self.across.from;
        let mut scaled = Vec::with_capacity(self.down.first.len() * self.across.first.len());
        // Zeros follow the values, for the sums that go beyond them.
        let mut values = vec![0; width + TOGETHER];
        let mut rows = Vec::with_capacity(self.down.taps);
        for (&first, weights) in self.down.first.iter().zip(self.down.weights.chunks_exact(self.down.taps)) {
            let taken = samples[first as usize * width..].chunks_exact(width).take(weights.len());
            rows.clear();
            rows.extend(taken.map(|row| row.as_chunks::<COLUMNS>()));
            let (whole, rest) = values[..width].as_chunks_mut::<COLUMNS>();
            for (at, values) in whole.iter_mut().enumerate() {
                *values = down(rows.iter().map(|row| &row.0[at]), weights);
            }
            for (at, value) in rest.iter_mut().enumerate() {
                [*value] = down(rows.iter().map(|row| std::array::from_ref(&row.1[at])), weights);
            }
            match self.across.taps {
                8 => across::<8>(&self.across, &values, &mut scaled),
                16 => across::<16>(&self.across, &values, &mut scaled),
                24 => across::<24>(&self.across, &values, &mut scaled),
                _ => across::<0>(&self.across, &values, &mut scaled),
            }
        }
        scaled
    }
}

/// Makes pictures of one size into those of another one. The planes are 8-bit
/// 4:2:0.
pub struct Scaler {
    luma: Plane,
    chroma: Plane,
}

/// Where the first sample of colour lies, behind the first one of luma: how far to the
/// right and how far down (Figure E-1).
pub fn color_place(color: &ColorInfo) -> (f64, f64) {
    match color.chroma_location.unwrap_or(0) {
        1 => (0.5, 0.5),
        2 => (0.0, 0.0),
        3 => (0.5, 0.0),
        4 => (0.0, 1.0),
        5 => (0.5, 1.0),
        _ => (0.0, 0.5),
    }
}

impl Scaler {
    /// The numbers of the new size are even. The samples of colour lie at `place`
    /// ([`color_place`]), and those of the new picture at `new_place`.
    pub fn new(from: (u32, u32), to: (u32, u32), place: (f64, f64), new_place: (f64, f64)) -> R<Scaler> {
        let [from_w, from_h, to_w, to_h] = [from.0, from.1, to.0, to.1].map(|size| size as usize);
        let (across, down) = (from_w as f64 / to_w as f64, from_h as f64 / to_h as f64);
        Ok(Scaler {
            luma: Plane { down: Axis::new(from_h, to_h, down, 1.0, (0.0, 0.0), 1)?, across: Axis::new(from_w, to_w, across, 1.0, (0.0, 0.0), TOGETHER)? },
            chroma: Plane {
                down: Axis::new(from_h.div_ceil(2), to_h / 2, down, 2.0, (place.1, new_place.1), 1)?,
                across: Axis::new(from_w.div_ceil(2), to_w / 2, across, 2.0, (place.0, new_place.0), TOGETHER)?,
            },
        })
    }

    pub fn scale(&self, planes: [&[u8]; 3]) -> [Vec<u8>; 3] {
        [self.luma.scale(planes[0]), self.chroma.scale(planes[1]), self.chroma.scale(planes[2])]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_files::Random;

    /// The sums of the specification, one sample after the other.
    fn defined(plane: &Plane, samples: &[u8]) -> Vec<u8> {
        let Plane { down, across } = plane;
        let sum = |axis: &Axis, i: usize, value: &dyn Fn(usize) -> i64| -> i64 {
            let weights = &axis.weights[i * axis.taps..][..axis.taps];
            let used = weights.iter().zip(axis.first[i] as usize..).filter(|(&weight, _)| weight != 0);
            used.map(|(&weight, k)| weight as i64 * value(k)).sum()
        };
        let mut scaled = Vec::new();
        for y in 0..down.first.len() {
            let row: Vec<i64> = (0..across.from)
                .map(|x| (sum(down, y, &|k| samples[k * across.from + x] as i64) + 128) >> 8)
                .collect();
            scaled.extend((0..across.first.len()).map(|x| ((sum(across, x, &|k| row[k]) + (1 << 19)) >> 20).clamp(0, 255) as u8));
        }
        scaled
    }

    fn plane(from: (usize, usize), to: (usize, usize)) -> Plane {
        let axis = |from: usize, to: usize, together| Axis::new(from, to, from as f64 / to as f64, 1.0, (0.0, 0.0), together).ok().unwrap();
        Plane { down: axis(from.1, to.1, 1), across: axis(from.0, to.0, TOGETHER) }
    }

    #[test]
    fn many_samples_at_once_give_what_the_sums_define() {
        let mut random = Random(1);
        for _ in 0..400 {
            let [a, b, c, d] = [0; 4].map(|_| random.below(70) as usize + 1);
            let plane = plane((a, b), (c, d));
            let samples: Vec<u8> = (0..a * b).map(|_| random.below(256) as u8).collect();
            assert!(plane.scale(&samples) == defined(&plane, &samples), "{a}x{b} to {c}x{d}");
            // As far beyond black and white as a filter goes.
            let samples: Vec<u8> = (0..a * b).map(|_| if random.below(2) == 0 { 0 } else { 255 }).collect();
            assert!(plane.scale(&samples) == defined(&plane, &samples), "{a}x{b} to {c}x{d}, extreme");
        }
    }

    /// The weights are those of the filter, and the least and the greatest sum that
    /// they can give fit the numbers.
    #[test]
    fn weights() {
        for (from, to) in [(1920, 1280), (1280, 1920), (1080, 1080), (7, 3), (3, 7), (1, 5), (4096, 2), (2, 4096), (854, 853)] {
            let ratio = from as f64 / to as f64;
            let axis = Axis::new(from, to, ratio, 1.0, (0.0, 0.0), TOGETHER).ok().unwrap();
            for (i, weights) in axis.weights.chunks_exact(axis.taps).enumerate() {
                let at = ratio * (i as f64 + 0.5) - 0.5;
                let filter = |k: i64| lanczos((k as f64 - at) / ratio.max(1.0));
                let reach = -4 * from as i64 - 8..5 * from as i64 + 8;
                let whole: f64 = reach.clone().map(filter).sum();
                let first = axis.first[i] as i64;
                for (&weight, k) in weights.iter().zip(first..) {
                    let real: f64 = match k {
                        k if k >= from as i64 => 0.0,
                        k if k == 0 && k == from as i64 - 1 => whole,
                        0 => (reach.start..=0).map(filter).sum(),
                        k if k == from as i64 - 1 => (k..reach.end).map(filter).sum(),
                        k => filter(k),
                    };
                    assert!((weight as f64 - ONE * real / whole).abs() <= 1.0, "{from} to {to}: {i}, {k}");
                }
                assert_eq!(weights.iter().map(|&weight| weight as i32).sum::<i32>(), 16384);
            }
        }
    }

    #[test]
    fn an_even_area_keeps_its_value() {
        for (from, to) in [((40, 30), (26, 20)), ((26, 20), (40, 30)), ((2, 2), (64, 64)), ((64, 64), (2, 2))] {
            let scaler = Scaler::new(from, to, (0.0, 0.5), (0.0, 0.5)).ok().unwrap();
            for value in 0..=255 {
                let luma = vec![value; (from.0 * from.1) as usize];
                let chroma = vec![255 - value; luma.len() / 4];
                let scaled = scaler.scale([&luma, &chroma, &chroma]);
                assert!(scaled[0].iter().all(|&sample| sample == value), "{value}");
                assert!(scaled[1..].concat().iter().all(|&sample| sample == 255 - value), "{value}");
                assert_eq!(scaled.map(|plane| plane.len()), [1, 4, 4].map(|part| (to.0 * to.1) as usize / part));
            }
        }
    }

    /// A slope in the picture stays where it is, for luma and for every place of the
    /// samples of colour.
    #[test]
    fn everything_stays_in_its_place() {
        // The distance of the first sample of colour from the first one of luma.
        let places = [(0.0, 0.5), (0.5, 0.5), (0.0, 0.0), (0.5, 0.0), (0.0, 1.0), (0.5, 1.0)];
        let stated = (0..6).map(|place| Some(place as u8)).zip(places).chain([(None, places[0])]);
        for (chroma_location, (across, down)) in stated {
            let color = ColorInfo { chroma_location, ..Default::default() };
            for (from, to) in [((120, 120), (80, 80)), ((80, 80), (120, 120)), ((120, 120), (50, 50)), ((121, 121), (80, 80)), ((79, 79), (120, 120))] {
                let scaler = Scaler::new(from, to, color_place(&color), color_place(&color)).ok().unwrap();
                let ratio = from.0 as f64 / to.0 as f64;
                for is_down in [false, true] {
                    // The slope at this distance from the first sample of luma.
                    let slope = |at: f64| 20.0 + 1.75 * at;
                    let plane = |size: usize, step: f64, places: (f64, f64), of: &dyn Fn(f64) -> f64| -> Vec<f64> {
                        let place = if is_down { places.1 } else { places.0 };
                        let along = |i: usize| if is_down { i / size } else { i % size };
                        (0..size * size).map(|i| of(step * along(i) as f64 + place)).collect()
                    };
                    let (size, new) = (from.0 as usize, to.0 as usize);
                    let stored = |plane: Vec<f64>| plane.iter().map(|value| value.round() as u8).collect::<Vec<u8>>();
                    let luma = stored(plane(size, 1.0, (0.0, 0.0), &slope));
                    let chroma = stored(plane(size.div_ceil(2), 2.0, (across, down), &slope));
                    let scaled = scaler.scale([&luma, &chroma, &chroma]);
                    // The first sample of luma lies half a sample from the edge.
                    let moved = |at: f64| slope(ratio * (at + 0.5) - 0.5);
                    let expected = [plane(new, 1.0, (0.0, 0.0), &moved), plane(new / 2, 2.0, (across, down), &moved)];
                    for (scaled, expected, new) in [(&scaled[0], &expected[0], new), (&scaled[1], &expected[1], new / 2)] {
                        let inside = 6..new - 6;
                        for i in (0..new * new).filter(|i| inside.contains(&(i % new)) && inside.contains(&(i / new))) {
                            let (is, is_to) = (scaled[i] as f64, expected[i]);
                            assert!((is - is_to).abs() <= 1.1, "{chroma_location:?}, {from:?} to {to:?}: {is} instead of {is_to}");
                        }
                    }
                }
            }
        }
    }

    /// Lines that are too fine for the new size become an even area, and no coarser
    /// lines.
    #[test]
    fn fine_lines_do_not_turn_into_coarse_ones() {
        let plane = plane((400, 400), (170, 170));
        let lines = |of: fn(usize, usize) -> usize| -> Vec<u8> {
            (0..160_000).map(|i| if of(i % 400, i / 400) % 2 == 0 { 0 } else { 255 }).collect()
        };
        for samples in [lines(|x, _| x), lines(|_, y| y), lines(|x, y| x + y)] {
            let scaled = plane.scale(&samples);
            let inside = (0..scaled.len()).filter(|i| (4..166).contains(&(i % 170)) && (4..166).contains(&(i / 170)));
            let range = inside.map(|i| scaled[i]).fold((255, 0), |range, sample| (range.0.min(sample), range.1.max(sample)));
            assert!(range.0 >= 124 && range.1 <= 131, "{range:?}");
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// The largest value of a pass is 255 down the columns and `LARGEST` along the rows.
    #[kani::proof]
    #[kani::solver(kissat)]
    fn a_product_keeps_to_its_bound() {
        let [value, weight]: [i16; 2] = kani::any();
        let largest = if kani::any() { 255 } else { LARGEST };
        kani::assume(value.unsigned_abs() as i32 <= largest);
        let product = value as i32 * weight as i32;
        assert!(product.unsigned_abs() <= largest as u32 * weight.unsigned_abs() as u32);
    }

    /// Such products can be added in any order and number, as long as the magnitudes
    /// of the weights have a sum of at most 2 * `ONE`: with each product, the bound of
    /// the sum grows by that of the product, and it never exceeds this one.
    #[kani::proof]
    fn a_sum_stays_exact() {
        let ([sum, product], [bound, more]): ([i32; 2], [u32; 2]) = kani::any();
        kani::assume(sum.unsigned_abs() <= bound && product.unsigned_abs() <= more);
        kani::assume(bound as u64 + more as u64 <= LARGEST as u64 * 2 * ONE as u64);
        let result = add(sum, product);
        assert_eq!(result as i64, sum as i64 + product as i64);
        assert!(result.unsigned_abs() <= bound + more);
    }

    /// Nothing is lost at the end of the passes, for all sums that keep to the bounds.
    #[kani::proof]
    fn the_results_fit() {
        let sum: i32 = kani::any();
        kani::assume(sum.unsigned_abs() <= 255 * 2 * ONE as u32);
        let value = value_of(sum) as i32;
        assert!(value == (sum + 128) >> 8 && value.abs() <= LARGEST);
        let sum: i32 = kani::any();
        kani::assume(sum.unsigned_abs() <= LARGEST as u32 * 2 * ONE as u32);
        assert_eq!(sample_of(sum) as i32, ((sum + (1 << 19)) >> 20).clamp(0, 255));
    }
}
