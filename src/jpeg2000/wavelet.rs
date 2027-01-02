//! JPEG 2000 subband reconstruction and reversible decomposition, T.800 Annexes E and F.
//! Coordinates start at zero. LL, HL, LH and HH occupy quadrants in raster order.

use crate::{corrupt, R};

#[derive(Clone, Copy)]
struct Level {
    width: usize,
    height: usize,
    stride: usize,
}

fn layout(len: usize, w: usize, h: usize, levels: usize) -> R<(Level, Vec<Level>)> {
    if w == 0 || h == 0 || w.checked_mul(h) != Some(len) {
        return Err(corrupt("invalid_bitstream", "JPEG 2000 wavelet dimensions do not match tile component"));
    }
    let mut active = Level { width: w, height: h, stride: w };
    let mut plan = Vec::new();
    for _ in 0..levels {
        // A length-one sequence starting at an even index is unchanged
        // (F.3.6). All further high subbands of a single pixel are empty.
        if active.width == 1 && active.height == 1 { break; }
        plan.push(active);
        active.width = active.width.div_ceil(2);
        active.height = active.height.div_ceil(2);
    }
    Ok((active, plan))
}

impl Level {
    fn transform<T: Copy>(self, data: &mut [T], scratch: &mut [T], forward: bool,
                          lift: fn(&mut [T]) -> R<()>) -> R<()> {
        // F.4.2 filters columns before rows. F.3.2 reverses that order.
        // Interleave each axis independently as it is read or written.
        for vertical in [forward, !forward] {
            let (len, count, step, pitch) = if vertical {
                (self.height, self.width, self.stride, 1)
            } else {
                (self.width, self.height, 1, self.stride)
            };
            if len == 1 { continue; }
            let line = &mut scratch[..len];
            let packed = |i: usize| i / 2 + if i % 2 == 0 { 0 } else { len.div_ceil(2) };
            for n in 0..count {
                let base = n * pitch;
                for (i, x) in line.iter_mut().enumerate() {
                    let pos = if forward { i } else { packed(i) };
                    *x = data[base + pos * step];
                }
                lift(line)?;
                for (i, &x) in line.iter().enumerate() {
                    let pos = if forward { packed(i) } else { i };
                    data[base + pos * step] = x;
                }
            }
        }
        Ok(())
    }
}

// Symmetric extension about the endpoints (F.3.7) is preserved by
// every lifting step. Each step only needs the two nearest neighbours.
fn neighbours(i: usize, len: usize) -> (usize, usize) {
    let left = if i == 0 { 1 } else { i - 1 };
    let right = if i + 1 == len { i - 1 } else { i + 1 };
    (left, right)
}

fn lift53(line: &mut [i32], parity: usize, sign: i64) -> R<()> {
    for i in (parity..line.len()).step_by(2) {
        let (left, right) = neighbours(i, line.len());
        let sum = i64::from(line[left]) + i64::from(line[right]);
        // Arithmetic right shift implements floor division, also for
        // negative sums. The even update has a two-unit rounding bias.
        let delta = if parity == 0 { (sum + 2) >> 2 } else { sum >> 1 };
        line[i] = i32::try_from(i64::from(line[i]) + sign * delta)
            .map_err(|_| corrupt("invalid_bitstream", "JPEG 2000 reversible wavelet value exceeds i32"))?;
    }
    Ok(())
}

pub(super) fn forward(samples: &mut [i32], w: usize, h: usize, levels: usize) -> R<()> {
    let (_, plan) = layout(samples.len(), w, h, levels)?;
    let mut scratch = vec![0; w.max(h)];
    for level in plan {
        level.transform(samples, &mut scratch, true, |line| {
            lift53(line, 1, -1)?;
            lift53(line, 0, 1)
        })?;
    }
    Ok(())
}

// Equation F-7 and Table F.4. Both the scaling and the four lifting
// steps retain fractional precision across the whole decomposition.
fn inverse97(line: &mut [f64]) -> R<()> {
    const K: f64 = 1.230_174_104_914_001;
    const STEPS: [(usize, f64); 4] = [
        (0, 0.443_506_852_043_971),
        (1, 0.882_911_075_530_934),
        (0, -0.052_980_118_572_961),
        (1, -1.586_134_342_059_924),
    ];
    for (i, x) in line.iter_mut().enumerate() {
        *x *= if i % 2 == 0 { K } else { 1.0 / K };
    }
    for (parity, factor) in STEPS {
        for i in (parity..line.len()).step_by(2) {
            let (left, right) = neighbours(i, line.len());
            line[i] -= factor * (line[left] + line[right]);
        }
    }
    Ok(())
}

fn dequantize(sample: i32, step: f64) -> f64 {
    // Equation E-6, r = 1/2 for complete coding passes. A zero
    // coefficient stays zero, including when the band has no data.
    (f64::from(sample) + f64::from(sample.signum()) * 0.5) * step
}

pub(super) fn round_sample(value: f64) -> R<i32> {
    // Round once, with exact halves towards the higher integer.
    if !(-2_147_483_648.5..2_147_483_647.5).contains(&value) {
        return Err(corrupt("invalid_bitstream", "JPEG 2000 irreversible wavelet value exceeds i32"));
    }
    let integer = value as i64;
    let fraction = value - integer as f64;
    Ok((integer + i64::from(fraction >= 0.5) - i64::from(fraction < -0.5)) as i32)
}

pub(super) fn inverse(samples: &mut [i32], w: usize, h: usize, levels: usize,
                      steps: Option<&[f64]>) -> R<()> {
    synthesis(samples,w,h,levels,steps,false)
}

pub(super) fn synthesis(samples:&mut [i32], w:usize,h:usize,levels:usize,
                        steps:Option<&[f64]>, fractional:bool) -> R<()> {
    let Some(steps) = steps else {
        let (_, plan) = layout(samples.len(), w, h, levels)?;
        let mut scratch = vec![0; w.max(h)];
        for level in plan.into_iter().rev() {
            level.transform(samples, &mut scratch, false, |line| {
                lift53(line, 0, -1)?;
                lift53(line, 1, 1)
            })?;
        }
        return Ok(());
    };

    let values = irreversible(samples,w,h,levels,steps,fractional)?;
    for (sample, value) in samples.iter_mut().zip(values) {
        *sample = round_sample(value)?;
    }
    Ok(())
}

// G.3.2 takes the unrounded wavelet outputs as its inputs.
pub(super) fn irreversible(samples:&[i32], w:usize, h:usize, levels:usize,
                           steps:&[f64], fractional:bool) -> R<Vec<f64>> {
    let (mut low,plan) = layout(samples.len(),w,h,levels)?;
    if levels.checked_mul(3).and_then(|n| n.checked_add(1)) != Some(steps.len())
        || steps.iter().any(|&s| !s.is_finite() || s <= 0.0) {
        return Err(corrupt("invalid_bitstream", "invalid JPEG 2000 subband quantization steps"));
    }
    let restore = |v,step| if fractional { f64::from(v)*0.5*step } else { dequantize(v,step) };
    let mut values = vec![0.0; samples.len()];
    let mut scratch = vec![0.0; w.max(h)];
    for y in 0..low.height {
        for i in y * w..y * w + low.width {
            values[i] = restore(samples[i], steps[0]);
        }
    }
    for (depth, level) in plan.into_iter().enumerate().rev() {
        // Each new resolution adds HL, LH, HH in that order. The
        // reconstructed LL quadrant is already present in values.
        let offset = 1 + 3 * (levels - depth - 1);
        for y in 0..level.height {
            let start = if y < low.height { low.width } else { 0 };
            for x in start..level.width {
                let band = if y < low.height { 0 } else if x < low.width { 1 } else { 2 };
                let i = y * w + x;
                values[i] = restore(samples[i], steps[offset + band]);
            }
        }
        level.transform(&mut values, &mut scratch, false, inverse97)?;
        low = level;
    }
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLANE: [i32; 15] = [5,-4,11,19,-9, 2,-3,-11,17,20, -6,0,7,8,1];

    #[test]
    fn reversible_odd_boundaries() {
        // Direct evaluation of F-9/F-10 with explicit signal extension.
        let mut samples = PLANE;
        forward(&mut samples, 5, 3, 2).unwrap();
        assert_eq!(samples, [-2,12,-6,-8,19, -7,1,-4,4,5, 7,-17,25,8,2]);
        inverse(&mut samples, 5, 3, 2, None).unwrap();
        assert_eq!(samples, PLANE);
    }

    #[test]
    fn irreversible_band_order() {
        // F-7 evaluated on explicitly extended signals at 60 decimal
        // digits, using distinct E-6 steps for all seven subbands.
        let mut coeff = PLANE;
        let steps = [0.75, 1.25, 2.0, 1.5, 0.25, 0.375, 3.0];
        inverse(&mut coeff, 5, 3, 2, Some(&steps)).unwrap();
        assert_eq!(coeff, [-9,-2,20,-3,-13, -14,12,4,0,-13, 14,2,3,-5,-17]);
    }

    #[test]
    fn singleton_axes_and_empty_bands() {
        for (w, h) in [(1,1), (1,8), (8,1), (7,8), (8,7), (9,13)] {
            let mut samples: Vec<_> = (0..w*h).map(|i| ((71 * i + 5) % 256) as i32 - 128).collect();
            let expected = samples.clone();
            forward(&mut samples, w, h, 8).unwrap();
            inverse(&mut samples, w, h, 8, None).unwrap();
            assert_eq!(samples, expected);
        }
        let mut one = [-3];
        inverse(&mut one, 1, 1, 1, Some(&[2.0, 1.0, 1.0, 1.0])).unwrap();
        assert_eq!(one, [-7]);
    }

    #[test]
    fn reject_invalid_dimensions_steps_and_ranges() {
        assert!(forward(&mut [1], usize::MAX, 2, 1).is_err());
        assert!(forward(&mut [i32::MIN, i32::MAX], 2, 1, 1).is_err());
        assert!(inverse(&mut [i32::MAX, i32::MIN], 2, 1, 1, None).is_err());
        for step in [f64::NAN, 0.0, -1.0, f64::MAX] {
            assert!(inverse(&mut [3], 1, 1, 0, Some(&[step])).is_err());
        }
        assert!(inverse(&mut [1], 1, 1, 2, Some(&[1.0])).is_err());
    }
}
