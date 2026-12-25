//! The MDCT of AAC and its inverse: from the samples of a window to its lines,
//! and back. An MDCT of 2 N lines is a DCT-IV, which is calculated with a complex
//! Fourier transform of N values, a quarter of the number of samples.

use crate::math::turn;

/// The factors w, w² and w³ for each of H values: real and imaginary parts,
/// with w = exp(-2πi · k / 4H).
type Turns<const H: usize> = [[[f64; H]; 2]; 3];

fn turns<const H: usize>() -> Turns<H> {
    let at = |power: usize, k: usize| turn(-((power * k) as f64) / (2 * H) as f64);
    std::array::from_fn(|p| [std::array::from_fn(|k| at(p + 1, k).0), std::array::from_fn(|k| at(p + 1, k).1)])
}

/// Join four transforms of H values each into one, wherever they follow each
/// other. The real and the imaginary parts are apart, and the loop goes over
/// whole arrays, so that the compiler calculates several values at once.
fn join<const H: usize>(re: &mut [f64], im: &mut [f64], turns: &Turns<H>) {
    let [[c1, s1], [c2, s2], [c3, s3]] = turns;
    let re = re.as_chunks_mut::<H>().0.as_chunks_mut::<4>().0;
    let im = im.as_chunks_mut::<H>().0.as_chunks_mut::<4>().0;
    for ([r0, r1, r2, r3], [i0, i1, i2, i3]) in re.iter_mut().zip(im) {
        for k in 0..H {
            // The input is in the order of reversed bits, so the second part
            // and the third one have changed places.
            let (ar, ai) = (r1[k] * c2[k] - i1[k] * s2[k], r1[k] * s2[k] + i1[k] * c2[k]);
            let (br, bi) = (r2[k] * c1[k] - i2[k] * s1[k], r2[k] * s1[k] + i2[k] * c1[k]);
            let (cr, ci) = (r3[k] * c3[k] - i3[k] * s3[k], r3[k] * s3[k] + i3[k] * c3[k]);
            let (even, odd) = ((r0[k] + ar, i0[k] + ai), (r0[k] - ar, i0[k] - ai));
            let (sum, difference) = ((br + cr, bi + ci), (br - cr, bi - ci));
            (r0[k], i0[k]) = (even.0 + sum.0, even.1 + sum.1);
            (r2[k], i2[k]) = (even.0 - sum.0, even.1 - sum.1);
            (r1[k], i1[k]) = (odd.0 + difference.1, odd.1 - difference.0);
            (r3[k], i3[k]) = (odd.0 - difference.1, odd.1 + difference.0);
        }
    }
}

/// Transform four values each.
fn fours(re: &mut [f64], im: &mut [f64]) {
    for (re, im) in re.as_chunks_mut::<4>().0.iter_mut().zip(im.as_chunks_mut::<4>().0) {
        let ([r0, r1, r2, r3], [i0, i1, i2, i3]) = (*re, *im);
        let (even, odd) = ((r0 + r1, i0 + i1), (r0 - r1, i0 - i1));
        let (sum, difference) = ((r2 + r3, i2 + i3), (r2 - r3, i2 - i3));
        *re = [even.0 + sum.0, odd.0 + difference.1, even.0 - sum.0, odd.0 - difference.1];
        *im = [even.1 + sum.1, odd.1 - difference.0, even.1 - sum.1, odd.1 + difference.0];
    }
}

/// Join two transforms of four values each, wherever they follow each other.
fn pairs(re: &mut [f64], im: &mut [f64]) {
    const R: f64 = std::f64::consts::FRAC_1_SQRT_2;
    for (re, im) in re.as_chunks_mut::<8>().0.iter_mut().zip(im.as_chunks_mut::<8>().0) {
        let ([a, b, c, d, r0, r1, r2, r3], [e, f, g, h, i0, i1, i2, i3]) = (*re, *im);
        let (r1, i1, r3, i3) = (R * (r1 + i1), R * (i1 - r1), R * (i3 - r3), -R * (r3 + i3));
        *re = [a + r0, b + r1, c + i2, d + r3, a - r0, b - r1, c - i2, d - r3];
        *im = [e + i0, f + i1, g - r2, h + i3, e - i0, f - i1, g + r2, h - i3];
    }
}

/// The steps of a Fourier transform of N values in the order of reversed bits.
pub trait Steps<const N: usize> {
    fn new() -> Self;
    fn run(&self, re: &mut [f64; N], im: &mut [f64; N]);
}

impl Steps<512> for (Turns<8>, Turns<32>, Turns<128>) {
    fn new() -> Self {
        (turns(), turns(), turns())
    }

    fn run(&self, re: &mut [f64; 512], im: &mut [f64; 512]) {
        fours(re, im);
        pairs(re, im);
        join(re, im, &self.0);
        join(re, im, &self.1);
        join(re, im, &self.2);
    }
}

impl Steps<64> for (Turns<4>, Turns<16>) {
    fn new() -> Self {
        (turns(), turns())
    }

    fn run(&self, re: &mut [f64; 64], im: &mut [f64; 64]) {
        fours(re, im);
        join(re, im, &self.0);
        join(re, im, &self.1);
    }
}

/// The transform for a window of 2 N lines.
pub struct Transform<const N: usize, S> {
    /// The places of the values in the order of reversed bits.
    places: [u16; N],
    /// exp(-πi · (8k + 1) / 16N), as real and imaginary parts.
    turns: [[f64; N]; 2],
    steps: S,
}

/// 1024 lines.
pub type Long = Transform<512, (Turns<8>, Turns<32>, Turns<128>)>;
/// 128 lines.
pub type Short = Transform<64, (Turns<4>, Turns<16>)>;

impl<const N: usize, S: Steps<N>> Transform<N, S> {
    pub fn new() -> Self {
        let at = |k: usize| turn(-((8 * k + 1) as f64) / (16 * N) as f64);
        Transform {
            places: std::array::from_fn(|k| (k.reverse_bits() >> (usize::BITS - N.trailing_zeros())) as u16),
            turns: [std::array::from_fn(|k| at(k).0), std::array::from_fn(|k| at(k).1)],
            steps: S::new(),
        }
    }

    /// The 4 N samples of a window from its 2 N lines, scaled so that full
    /// scale is 1. With M = 2 N, the sample n is the sum over all lines k of
    /// line(k) · cos(π / M · (n + (M + 1) / 2) · (k + 1 / 2)) / M / 32768.
    pub fn run(&self, lines: &[f32], out: &mut [f32]) {
        let out = &mut out[..4 * N];
        let (re, im) = self.values(lines);
        let scale = (1.0 / (2 * N) as f64) * (1.0 / 32768.0);
        let (mut even, mut odd) = ([0.0f32; N], [0.0f32; N]);
        for n in 0..N {
            even[n] = (scale * re[n]) as f32;
            odd[n] = (-scale * im[n]) as f32;
        }
        // The samples are its second half, the same backwards and negated, and
        // then the first half negated, first backwards and then forwards.
        let (first, second) = out.split_at_mut(2 * N);
        for n in 0..N / 2 {
            let (a, b) = (even[N / 2 + n], odd[N / 2 - 1 - n]);
            (first[2 * n], first[2 * n + 1]) = (a, b);
            (first[2 * N - 1 - 2 * n], first[2 * N - 2 - 2 * n]) = (-a, -b);
            let (a, b) = (even[n], odd[N - 1 - n]);
            (second[N - 1 - 2 * n], second[N - 2 - 2 * n]) = (-a, -b);
            (second[N + 2 * n], second[N + 2 * n + 1]) = (-a, -b);
        }
    }

    /// The 2 N lines of a window from its 4 N samples, scaled so that [`run`]
    /// undoes it, but for what the overlap with the next window takes away. The
    /// line k is the sum over all samples n of 2 · 32768 · sample(n) ·
    /// cos(π / M · (n + (M + 1) / 2) · (k + 1 / 2)), with M = 2 N.
    ///
    /// [`run`]: Self::run
    pub fn forward(&self, samples: &[f32], lines: &mut [f32]) {
        let (samples, lines) = (&samples[..4 * N], &mut lines[..2 * N]);
        // The samples whose cosines are the same, or the same negated, are added
        // first. What is left is a DCT-IV.
        let mut folded = [[0.0f32; N]; 2];
        let [first, second] = &mut folded;
        for n in 0..N {
            first[n] = -samples[3 * N - 1 - n] - samples[3 * N + n];
            second[n] = samples[n] - samples[2 * N - 1 - n];
        }
        let (re, im) = self.values(folded.as_flattened());
        for n in 0..N {
            lines[2 * n] = (65536.0 * re[n]) as f32;
            lines[2 * N - 1 - 2 * n] = (-65536.0 * im[n]) as f32;
        }
    }

    /// The DCT-IV of 2 N = M values: in the first array its values 2 n, in the
    /// second one its values M - 1 - 2 n, negated.
    #[inline(always)]
    fn values(&self, lines: &[f32]) -> ([f64; N], [f64; N]) {
        let lines = &lines[..2 * N];
        let [cos, sin] = &self.turns;
        let (mut re, mut im) = ([0.0f64; N], [0.0f64; N]);
        for k in 0..N {
            let (a, b) = (lines[2 * k] as f64, lines[2 * N - 1 - 2 * k] as f64);
            let place = self.places[k] as usize % N;
            re[place] = a * cos[k] - b * sin[k];
            im[place] = a * sin[k] + b * cos[k];
        }
        self.steps.run(&mut re, &mut im);
        for n in 0..N {
            (re[n], im[n]) = (re[n] * cos[n] - im[n] * sin[n], re[n] * sin[n] + im[n] * cos[n]);
        }
        (re, im)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::cos_pi;
    use crate::test_files::Random;

    /// Compare with the sum that defines the transform.
    fn check<const N: usize, S: Steps<N>>(lines: &[f32]) {
        let mut samples = vec![0.0; 4 * N];
        Transform::<N, S>::new().run(lines, &mut samples);
        let m = 2 * N;
        for (n, &sample) in samples.iter().enumerate() {
            // The angle in units of π / 4M, within one turn.
            let angle = |k: usize| ((2 * n + m + 1) * (2 * k + 1) % (8 * m)) as f64 / (4 * m) as f64;
            let sum: f64 = lines.iter().enumerate().map(|(k, &line)| line as f64 * cos_pi(angle(k))).sum();
            let expected = sum / m as f64 / 32768.0;
            let largest = lines.iter().fold(0.0, |largest: f32, line| largest.max(line.abs())) as f64 / 32768.0;
            assert!((sample as f64 - expected).abs() <= largest * 1e-7, "{n}: {sample} instead of {expected}");
        }
    }

    fn check_forward<const N: usize, S: Steps<N>>(samples: &[f32]) {
        let mut lines = vec![0.0; 2 * N];
        Transform::<N, S>::new().forward(samples, &mut lines);
        let m = 2 * N;
        for (k, &line) in lines.iter().enumerate() {
            let angle = |n: usize| ((2 * n + m + 1) * (2 * k + 1) % (8 * m)) as f64 / (4 * m) as f64;
            let sum: f64 = samples.iter().enumerate().map(|(n, &sample)| sample as f64 * cos_pi(angle(n))).sum();
            assert!((line as f64 - 65536.0 * sum).abs() <= 65536.0 * m as f64 * 1e-7, "{k}: {line} instead of {}", 65536.0 * sum);
        }
    }

    #[test]
    fn the_lines_are_those_of_the_definition() {
        let mut random = Random(4);
        let mut noise = |count: usize| (0..count).map(|_| random.value() as f32).collect::<Vec<f32>>();
        check_forward::<64, (Turns<4>, Turns<16>)>(&noise(256));
        check_forward::<512, (Turns<8>, Turns<32>, Turns<128>)>(&noise(2048));
    }

    #[test]
    fn the_samples_are_those_of_the_definition() {
        let mut random = Random(3);
        let mut noise = |count: usize| (0..count).map(|_| (random.value() * 30000.0) as f32).collect::<Vec<f32>>();
        check::<64, (Turns<4>, Turns<16>)>(&noise(128));
        check::<512, (Turns<8>, Turns<32>, Turns<128>)>(&noise(1024));
        // One line at a time.
        let single = |count: usize, line: usize| (0..count).map(|k| if k == line { 9000.0 } else { 0.0 }).collect::<Vec<f32>>();
        (0..128).for_each(|line| check::<64, (Turns<4>, Turns<16>)>(&single(128, line)));
        for line in [0, 1, 2, 511, 512, 700, 1023] {
            check::<512, (Turns<8>, Turns<32>, Turns<128>)>(&single(1024, line));
        }
    }
}
