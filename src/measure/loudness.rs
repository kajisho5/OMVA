//! Loudness by BS.1770 and EBU R128 (loudness specification §2 and §3.2).
//!
//! A [`Meter`] takes the sound part by part. The result does not depend on how it
//! is divided, and what the meter keeps does not depend on the length of the
//! sound, except for a few numbers for each 100 ms.

use crate::math::{cos_pi, from_decibels, log10, sin_pi, turn};

pub struct Measurement {
    pub integrated_lufs: Option<f64>,
    pub true_peak_dbtp: Option<f64>,
    pub sample_peak_dbfs: Option<f64>,
    pub lra_lu: Option<f64>,
    pub momentary_max_lufs: Option<f64>,
    pub shortterm_max_lufs: Option<f64>,
    pub note: Option<String>,
    /// The sum of the mean squares of each block behind the K-weighting.
    blocks: Vec<f64>,
}

impl Measurement {
    /// The integrated loudness of the same sound with another gain in decibels.
    /// It is not always the sum of both: the absolute gate does not move with
    /// the sound, so other blocks can count.
    pub fn loudness_with(&self, gain: f64) -> Option<f64> {
        let factor = from_decibels(gain);
        integrated(&self.blocks, factor * factor).map(|gated| gated.1)
    }

    /// The gain in decibels with which the sound has this integrated loudness,
    /// or the nearest one found if there is none. `None` if the sound has no
    /// loudness.
    pub fn gain_to(&self, target: f64) -> Option<f64> {
        let mut gain = target - self.integrated_lufs?;
        let mut best = (f64::INFINITY, gain);
        // Each step is right unless another block comes in or drops out.
        for _ in 0..32 {
            let Some(loudness) = self.loudness_with(gain) else { break };
            let off = target - loudness;
            if off.abs() < best.0 {
                best = (off.abs(), gain);
            }
            if off.abs() < 1e-6 {
                break;
            }
            gain += off;
        }
        Some(best.1)
    }
}

// ===================== K-weighting =====================

/// One value for each channel. The second one is 0 if there is only one.
type Pair = [f64; 2];

/// A filter of second order, and what it keeps of each channel.
#[derive(Clone, Copy)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    /// The last two inputs and outputs, the newer one first.
    x: [Pair; 2],
    y: [Pair; 2],
}

impl Biquad {
    fn new(b0: f64, b1: f64, b2: f64, a1: f64, a2: f64) -> Self {
        Biquad { b: [b0, b1, b2], a: [a1, a2], x: [[0.0; 2]; 2], y: [[0.0; 2]; 2] }
    }

    fn process(&mut self, x: Pair) -> Pair {
        let ([b0, b1, b2], [a1, a2]) = (self.b, self.a);
        let y = std::array::from_fn(|c| {
            b0 * x[c] + b1 * self.x[0][c] + b2 * self.x[1][c] - a1 * self.y[0][c] - a2 * self.y[1][c]
        });
        self.x = [x, self.x[0]];
        self.y = [y, self.y[0]];
        y
    }

    /// Sound that has ended fades away for ever in the filter. A processor
    /// calculates very slowly with what is left of it in the end.
    fn forget_what_has_faded(&mut self) {
        for value in self.y.as_flattened_mut() {
            if value.abs() < 1e-150 {
                *value = 0.0;
            }
        }
    }
}

// K-weighting filter (loudness specification §3.2): the analog prototypes
// behind the coefficient tables of BS.1770, mapped to the actual sample rate
// (not hardcoded to 48 kHz).
fn k_weight_filters(fs: f64) -> (Biquad, Biquad) {
    let tangent = |frequency: f64, rate: f64| {
        let (cos, sin) = turn(frequency / rate);
        sin / cos
    };

    let f0 = 1681.974450955533;
    let g = 3.999843853973347;
    let q = 0.7071752369554196;
    let k = tangent(f0, fs);
    let vh = from_decibels(g);
    let vb = from_decibels(g * 0.4996667741545416);
    let a0 = 1.0 + k / q + k * k;
    let b0 = (vh + vb * k / q + k * k) / a0;
    let b1 = 2.0 * (k * k - vh) / a0;
    let b2 = (vh - vb * k / q + k * k) / a0;
    let a1 = 2.0 * (k * k - 1.0) / a0;
    let a2 = (1.0 - k / q + k * k) / a0;
    let stage1 = Biquad::new(b0, b1, b2, a1, a2);

    let f0b = 38.13547087602444;
    let qb = 0.5003270373238773;
    let kb = tangent(f0b, fs);
    let a0_of = |k: f64| 1.0 + k / qb + k * k;
    let a0b = a0_of(kb);
    // BS.1770 gives this stage the numerator 1, -2, 1 at 48 kHz, not divided
    // by a0. That is a passband gain of a0 at 48 kHz (+0.043 dB), which the
    // constant -0.691 presupposes. The same gain is kept at every sample rate.
    let n = a0_of(tangent(f0b, 48000.0)) / a0b;
    let a1b = 2.0 * (kb * kb - 1.0) / a0b;
    let a2b = (1.0 - kb / qb + kb * kb) / a0b;
    let stage2 = Biquad::new(n, -2.0 * n, n, a1b, a2b);

    (stage1, stage2)
}

// ===================== Energy =====================

/// The energy of the weighted sound: the sum of the squares of its samples in
/// all channels. It is kept for the pieces of time from which all blocks and
/// windows can be put together, so that none of them is added up twice.
struct Energy {
    /// The lengths of a block and of a window, in frames.
    block: u64,
    window: u64,
    /// The ends of the pieces of a hop, in frames from its beginning. The last
    /// one is the length of the hop.
    ends: Vec<u64>,
    /// The energy of each piece that is complete.
    pieces: Vec<f64>,
    /// The energy of each channel in the piece that is not, and how many frames
    /// it still lacks.
    open: Pair,
    left: u64,
}

impl Energy {
    fn new(rate: f64) -> Energy {
        let frames = |seconds: f64| (seconds * rate).round() as u64;
        let (block, window) = (frames(0.400), frames(3.0));
        // Without a hop there is one block and one window.
        let hop = Some(frames(0.100)).filter(|&hop| hop > 0).unwrap_or(u64::MAX);
        let mut ends = vec![block % hop, window % hop, hop];
        ends.retain(|&end| end > 0);
        ends.sort_unstable();
        ends.dedup();
        Energy { block, window, left: ends[0], ends, pieces: Vec::new(), open: [0.0; 2] }
    }

    /// The energy of `frames` more frames, at most `left`, is in the open piece.
    fn advance(&mut self, frames: u64) {
        self.left -= frames;
        if self.left == 0 {
            let [first, second] = std::mem::take(&mut self.open);
            self.pieces.push(first + second);
            let next = self.pieces.len() % self.ends.len();
            self.left = self.ends[next] - if next == 0 { 0 } else { self.ends[next - 1] };
        }
    }

    /// The energy of everything.
    fn total(&self) -> f64 {
        self.pieces.iter().sum::<f64>() + self.open[0] + self.open[1]
    }

    /// The mean square, over `length` frames from each hop on, as long as they
    /// lie within the sound.
    fn means(&self, length: u64) -> Vec<f64> {
        let hop = self.ends[self.ends.len() - 1];
        let ends = self.ends.iter().filter(|&&end| end <= length % hop).count();
        let count = (length / hop) as usize * self.ends.len() + ends;
        match count {
            0 => Vec::new(),
            _ => self.pieces.windows(count).step_by(self.ends.len()).map(|w| w.iter().sum::<f64>() / length as f64).collect(),
        }
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    let n = sorted.len();
    if n == 1 {
        return sorted[0];
    }
    let idx = p / 100.0 * (n as f64 - 1.0);
    let lo = idx.floor() as usize;
    let hi = idx.ceil() as usize;
    if lo == hi {
        return sorted[lo];
    }
    let frac = idx - lo as f64;
    sorted[lo] + (sorted[hi] - sorted[lo]) * frac
}

fn sinc(t: f64) -> f64 {
    if t == 0.0 {
        1.0
    } else {
        sin_pi(t) / (std::f64::consts::PI * t)
    }
}
fn blackman(w: f64) -> f64 {
    0.42 - 0.5 * cos_pi(2.0 * w) + 0.08 * cos_pi(4.0 * w)
}

/// Length of the interpolation filter: k = -15..=16 around each position.
const TAPS: usize = 32;

/// So many positions are looked at together.
pub(crate) const GROUP: usize = 16;

/// The values between samples in single precision, and how large they can be.
pub(crate) struct Between {
    /// The factors for each phase: 1/4, 2/4 and 3/4 between two samples.
    products: [[f32; TAPS]; 3],
    /// A value between two samples is at most `line` times the larger one plus
    /// `bend` times the largest second difference that the filter covers.
    line: f32,
    bend: f32,
}

/// sinc and window of each phase for every k.
fn interpolation() -> [[(f64, f64); 3]; TAPS] {
    std::array::from_fn(|i| {
        std::array::from_fn(|p| {
            let t = i as f64 - 15.0 - (p + 1) as f64 / 4.0;
            (sinc(t), blackman(t / 32.0 + 0.5))
        })
    })
}

impl Between {
    pub(crate) fn new() -> Between {
        let products: [[f64; TAPS]; 3] = std::array::from_fn(|p| interpolation().map(|taps| taps[p].0 * taps[p].1));
        let bounds = products.map(|taps| bounds(&taps));
        let largest = |bound: fn(&(f64, f64)) -> f64| bounds.iter().map(bound).fold(0.0, f64::max) as f32;
        let (line, bend) = (largest(|b| b.0).max(1.0), largest(|b| b.1));
        Between { products: products.map(|taps| taps.map(|tap| tap as f32)), line, bend }
    }

    /// Nothing at or between the samples of the middle one of three groups is
    /// larger, given the extremes of each. Apart from rounding.
    pub(crate) fn bound(&self, around: &[[f32; 2]; 3]) -> f32 {
        let bend = around[0][1].max(around[1][1]).max(around[2][1]);
        // `line` is not less than 1.
        around[1][0] * self.line + bend * self.bend
    }

    /// The values behind each sample of a group, for each phase. `x` begins 15
    /// samples in front of the group.
    pub(crate) fn group(&self, x: &[f32]) -> [[f32; GROUP]; 3] {
        let x: &[f32; TAPS + GROUP] = x.first_chunk().expect("the blocks behind a group have more samples than it needs");
        self.products.map(|taps| {
            let mut y = [0.0; GROUP];
            for i in 0..TAPS {
                for n in 0..GROUP {
                    y[n] += x[i + n] * taps[i];
                }
            }
            y
        })
    }
}

/// The true peak: the largest absolute value of the samples and of what lies
/// between them, by 4x oversampling with a windowed-sinc interpolator (Blackman
/// window), per ITU-R BS.1770 Annex 2 guidance. The formula is fixed in loudness
/// specification §2.2, and the result is that of the formula to the last bit.
///
/// Few values need to be calculated for that. It is enough to know of the others
/// that they are smaller than one that has been found (specification §2.2.1).
struct TruePeak {
    /// The value of a sample with the integer 1.
    step: f64,
    /// sinc and window of the phases 1/4, 2/4 and 3/4 for every k. They stay two
    /// factors: x * sinc * window in this order rounds as the formula does.
    filter: [[(f64, f64); 3]; TAPS],
    between: Between,
    /// The samples of each channel that are still needed: from the 16th in front
    /// of the next position on. In front of the sound they are 0.
    samples: [Vec<i32>; 2],
    peak: f64,
}

impl TruePeak {
    fn new(step: f64) -> TruePeak {
        TruePeak { step, filter: interpolation(), between: Between::new(), samples: [vec![0; GROUP], vec![0; GROUP]], peak: 0.0 }
    }

    /// What has to be exceeded in single precision for a value to be calculated.
    /// The margin is twice as large as all errors together: at most 35 roundings
    /// of 2^-24 each, of sums that are not larger than 2.4 times the peak.
    fn limit(&self) -> f32 {
        (self.peak * (1.0 - 1e-5)) as f32
    }

    /// The next samples of a channel, none of which may exceed the peak. Looks at
    /// all positions that have the samples they need.
    fn push(&mut self, channel: usize, next: impl Iterator<Item = i32>) {
        let mut samples = std::mem::take(&mut self.samples[channel]);
        samples.extend(next);
        let step = self.step as f32;
        let x: Vec<f32> = samples.iter().map(|&x| x as f32 * step).collect();
        let blocks: Vec<[f32; 2]> = x.windows(GROUP + 2).step_by(GROUP).map(extremes).collect();
        let mut seen = 0;
        for around in blocks.array_windows() {
            if self.between.bound(around) > self.limit() {
                self.calculate(&samples[seen + 1..], &x[seen + 1..]);
            }
            seen += GROUP;
        }
        self.samples[channel] = samples[seen..].to_vec();
    }

    /// Calculate the values of a group. Its first position needs the first
    /// samples of `samples`, which are also in `x`.
    fn calculate(&mut self, samples: &[i32], x: &[f32]) {
        for (phase, values) in self.between.group(x).iter().enumerate() {
            for (n, y) in values.iter().enumerate() {
                if y.abs() > self.limit() {
                    // The sum takes its terms in the order of k.
                    let y = self.filter.iter().zip(&samples[n..]).fold(0.0, |y, (taps, &x)| {
                        let (sinc, window) = taps[phase];
                        y + x as f64 * self.step * sinc * window
                    });
                    self.peak = self.peak.max(f64::abs(y));
                }
            }
        }
    }

    fn finish(mut self) -> f64 {
        // Behind the sound the samples are 0. That some values between them are
        // looked at as well does no harm: they are smaller than the largest
        // sample, because the taps for the samples in front add up to 0.55.
        for channel in 0..2 {
            self.push(channel, [0; 3 * GROUP].into_iter());
        }
        self.peak
    }
}

/// Factors that say how large sum(taps[i] * x[i]) can be: the first for the
/// larger one of |x[15]| and |x[16]|, the second for the largest second
/// difference x[i-1] - 2 x[i] + x[i+1] (specification §2.2.1).
fn bounds(taps: &[f64; TAPS]) -> (f64, f64) {
    // The taps are those of a straight line between both samples and a rest
    // whose sum and first moment are 0. Such a rest is itself the second
    // difference of other factors.
    let sum: f64 = taps.iter().sum();
    let second: f64 = taps.iter().enumerate().map(|(i, tap)| (i as f64 - 15.0) * tap).sum();
    let first = sum - second;
    let (mut factor, mut change, mut bend) = (0.0f64, 0.0, 0.0);
    for (i, tap) in taps.iter().enumerate() {
        change += match i {
            15 => tap - first,
            16 => tap - second,
            _ => *tap,
        };
        factor += change;
        bend += factor.abs();
    }
    (first.abs() + second.abs(), bend)
}

/// The largest absolute value of the first 17 of 18 samples, and of the second
/// differences.
pub(crate) fn extremes(x: &[f32]) -> [f32; 2] {
    const LANES: usize = 4;
    let larger = |a: f32, b: f32| if a > b { a } else { b };
    let mut largest = [[0.0; LANES]; 2];
    for x in x.windows(LANES + 2).step_by(LANES) {
        for lane in 0..LANES {
            largest[0][lane] = larger(largest[0][lane], x[lane].abs());
            largest[1][lane] = larger(largest[1][lane], (x[lane] - 2.0 * x[lane + 1] + x[lane + 2]).abs());
        }
    }
    largest[0][0] = larger(largest[0][0], x[GROUP].abs());
    largest.map(|lanes| lanes.into_iter().fold(0.0, larger))
}

fn lra_from_shortterm(st_values: &[f64], l_abs: f64) -> Option<f64> {
    let thr = l_abs - 20.0;
    let mut gated: Vec<f64> = st_values
        .iter()
        .cloned()
        .filter(|s| *s > -70.0 && *s > thr && s.is_finite())
        .collect();
    if gated.is_empty() {
        None
    } else {
        gated.sort_by(|a, b| a.total_cmp(b));
        let p10 = percentile(&gated, 10.0);
        let p95 = percentile(&gated, 95.0);
        Some(p95 - p10)
    }
}

// ===================== The meter =====================

/// Measures sound of one or two channels.
pub struct Meter {
    channels: usize,
    step: f64,
    frames: u64,
    /// The largest absolute value of the integers.
    peak: u32,
    true_peak: TruePeak,
    weighting: [Biquad; 2],
    energy: Energy,
}

impl Meter {
    /// The samples are integers of `bits` bits.
    pub fn new(channels: usize, sample_rate: u32, bits: u16) -> Meter {
        let step = 1.0 / (1u64 << (bits - 1)) as f64;
        Meter {
            channels,
            step,
            frames: 0,
            peak: 0,
            true_peak: TruePeak::new(step),
            weighting: k_weight_filters(sample_rate as f64).into(),
            energy: Energy::new(sample_rate as f64),
        }
    }

    /// Take the next frames. Their samples are interleaved.
    pub fn push(&mut self, samples: &[i32]) {
        self.peak = samples.iter().fold(self.peak, |peak, x| peak.max(x.unsigned_abs()));
        self.true_peak.peak = self.true_peak.peak.max(self.peak as f64 * self.step);
        for channel in 0..self.channels {
            self.true_peak.push(channel, samples.chunks_exact(self.channels).map(|frame| frame[channel]));
        }

        let mut rest = samples;
        while rest.len() >= self.channels {
            let count = ((rest.len() / self.channels) as u64).min(self.energy.left);
            let (part, behind) = rest.split_at(count as usize * self.channels);
            match self.channels {
                1 => self.weigh(part.iter().map(|&x| [x, 0])),
                _ => self.weigh(part.chunks_exact(2).map(|x| [x[0], x[1]])),
            }
            self.energy.advance(count);
            self.frames += count;
            rest = behind;
        }
    }

    /// Add the energy of these frames behind the K-weighting to the open piece.
    fn weigh(&mut self, frames: impl Iterator<Item = [i32; 2]>) {
        // Copies, which a processor can keep in its registers.
        let [mut first, mut second] = self.weighting;
        let mut energy = self.energy.open;
        // Converted some at a time. The compiler (Rust 1.101) calculates both
        // channels together only if they come from the memory together.
        let mut inputs = frames.map(|frame| frame.map(|x| x as f64 * self.step));
        let mut some = [[0.0; 2]; 256];
        loop {
            let count = some.iter_mut().zip(&mut inputs).map(|(place, input)| *place = input).count();
            for x in &some[..count] {
                let y = second.process(first.process(*x));
                energy = [energy[0] + y[0] * y[0], energy[1] + y[1] * y[1]];
            }
            if count < some.len() {
                break;
            }
        }
        self.weighting = [first, second];
        self.weighting.iter_mut().for_each(Biquad::forget_what_has_faded);
        self.energy.open = energy;
    }

    /// Values that cannot be measured are None, with the reason in `note`.
    pub fn finish(self) -> Measurement {
        let nothing = |note: &str| Measurement {
            integrated_lufs: None,
            true_peak_dbtp: None,
            sample_peak_dbfs: None,
            lra_lu: None,
            momentary_max_lufs: None,
            shortterm_max_lufs: None,
            note: Some(note.to_string()),
            blocks: Vec::new(),
        };
        if self.frames == 0 {
            return nothing("no audio samples present");
        }
        if self.peak == 0 {
            return nothing("input is digital silence; loudness is not measurable");
        }

        let Energy { block, window, .. } = self.energy;
        // A sound that is shorter than a block is one block.
        let blocks = match block > 0 && self.frames >= block {
            true => self.energy.means(block),
            false => vec![self.energy.total() / self.frames as f64],
        };
        let (ungated, integrated) = integrated(&blocks, 1.0).unzip();
        let short: Vec<f64> = self.energy.means(window).into_iter().map(loudness).collect();
        let highest = |values: &mut dyn Iterator<Item = f64>| values.filter(|l| l.is_finite()).reduce(f64::max);
        Measurement {
            integrated_lufs: integrated,
            true_peak_dbtp: Some(20.0 * log10(self.true_peak.finish())),
            sample_peak_dbfs: Some(20.0 * log10(self.peak as f64 * self.step)),
            lra_lu: ungated.and_then(|all| lra_from_shortterm(&short, all)),
            momentary_max_lufs: highest(&mut blocks.iter().copied().map(loudness)),
            shortterm_max_lufs: highest(&mut short.iter().copied()),
            note: integrated.is_none().then(|| "all blocks at or below the -70 LUFS absolute gate".to_string()),
            blocks,
        }
    }
}

/// The loudness of the blocks above the absolute gate, and the integrated
/// loudness, if the energy of each block is `factor` times as large (§2.1).
fn integrated(blocks: &[f64], factor: f64) -> Option<(f64, f64)> {
    let is_loud = |z: &f64, gate: f64| loudness(*z) > gate;
    let gated = |gate: f64| {
        let blocks = blocks.iter().map(|z| z * factor);
        mean(blocks.filter(|z| is_loud(z, -70.0) && is_loud(z, gate))).map(loudness)
    };
    let all = gated(-70.0)?;
    Some((all, gated(all - 10.0)?))
}

/// The loudness of a sum of mean squares (§2.1).
fn loudness(z: f64) -> f64 {
    if z > 0.0 { -0.691 + 10.0 * log10(z) } else { f64::NEG_INFINITY }
}

fn mean(values: impl Iterator<Item = f64>) -> Option<f64> {
    let (count, sum) = values.fold((0u64, 0.0), |(count, sum), value| (count + 1, sum + value));
    (count > 0).then(|| sum / count as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_files::Random;

    /// Interleaved samples of `length` frames: `value(frame, channel)` times full
    /// scale.
    fn sound(length: usize, channels: usize, bits: u16, mut value: impl FnMut(usize, usize) -> f64) -> Vec<i32> {
        let top = (1u64 << (bits - 1)) as f64;
        let mut stored = |i: usize| (value(i / channels, i % channels) * top).round().clamp(-top, top - 1.0) as i32;
        (0..length * channels).map(&mut stored).collect()
    }

    /// A meter that has got the samples in parts of random length.
    fn meter(samples: &[i32], channels: usize, rate: u32, bits: u16, random: &mut Random) -> Meter {
        let mut meter = Meter::new(channels, rate, bits);
        let mut rest = samples;
        while !rest.is_empty() {
            let most = random.one_of(&[1, 7, 40, 1000, 100_000]);
            let count = (random.below(most) as usize + 1).min(rest.len() / channels) * channels;
            meter.push(&rest[..count]);
            rest = &rest[count..];
        }
        meter
    }

    /// The formula of loudness specification §2.2, term by term.
    fn true_peak_by_definition(samples: &[i32], channels: usize, bits: u16) -> f64 {
        let step = 1.0 / (1u64 << (bits - 1)) as f64;
        let frames = (samples.len() / channels) as isize;
        let factors = |p: i32, k: i32| {
            let t = k as f64 - p as f64 / 4.0;
            (k as isize, sinc(t), blackman(t / 32.0 + 0.5))
        };
        let phases = [1, 2, 3].map(|p| (-15..=16).map(|k| factors(p, k)).collect::<Vec<_>>());
        let mut peak = 0.0f64;
        for ch in 0..channels {
            let x = |n: isize| if (0..frames).contains(&n) { samples[n as usize * channels + ch] as f64 * step } else { 0.0 };
            for n in 0..frames {
                peak = peak.max(x(n).abs());
                for terms in &phases {
                    let y = terms.iter().fold(0.0, |y, (k, sinc, window)| y + x(n + k) * sinc * window);
                    peak = peak.max(y.abs());
                }
            }
        }
        peak
    }

    /// Sounds whose peak lies between samples, at a sample, at the ends, and at a
    /// place that is hardly louder than the rest.
    /// A quiet part below the absolute gate becomes louder than it with some
    /// gains, and counts then.
    #[test]
    fn a_gain_leads_to_the_loudness_although_the_gate_stays() {
        let mut random = Random(5);
        let mut noise = |level: f64| from_decibels(level) * (random.below(2001) as f64 / 1000.0 - 1.0);
        let samples = sound(48000 * 12, 1, 24, |frame, _| match frame / 48000 {
            0..3 => noise(-40.0),
            3..6 => noise(-54.0),
            _ => noise(-72.0),
        });
        let measured = |gain: f64| {
            let gained: Vec<i32> = samples.iter().map(|&x| (x as f64 * from_decibels(gain)).round() as i32).collect();
            let mut meter = Meter::new(1, 48000, 24);
            meter.push(&gained);
            meter.finish()
        };
        let plain = measured(0.0);
        let mut furthest = 0.0f64;
        for target in [-60.0, -43.0, -30.0, -23.0, -14.0] {
            let gain = plain.gain_to(target).unwrap();
            let reached = measured(gain).integrated_lufs.unwrap();
            assert!((reached - target).abs() < 0.001, "{target}: {reached} with {gain} dB");
            assert!((plain.loudness_with(gain).unwrap() - target).abs() < 1e-6);
            furthest = furthest.max((gain - (target - plain.integrated_lufs.unwrap())).abs());
        }
        assert!(furthest > 0.5, "the test needs a sound for which the difference is wrong: {furthest}");
        assert_eq!(plain.loudness_with(-60.0), None);
        assert_eq!(measured(-200.0).gain_to(-23.0), None);
    }

    #[test]
    fn the_true_peak_is_the_formula_of_the_specification_to_the_last_bit() {
        let mut random = Random(1);
        let lengths = [0, 1, 2, 3, 15, 16, 17, 31, 32, 33, 47, 48, 49, 50, 51, 64, 65, 66, 700, 2000];
        for (round, length) in lengths.into_iter().cycle().take(600).enumerate() {
            let channels = 1 + random.below(2) as usize;
            let bits = random.one_of(&[8, 16, 24, 32]);
            let turns = random.one_of(&[0.25, 1.0 / 3.0, 0.4999, 0.5, 0.45, 0.1, 0.001, 0.0]);
            let (phase, volume) = (random.value(), random.one_of(&[1.0, 0.5, 0.01]));
            let sine = |n: usize| (std::f64::consts::TAU * (turns * n as f64 + phase)).sin();
            let kind = random.below(6);
            let samples = sound(length, channels, bits, |n, channel| volume * match kind {
                0 => random.value(),
                // Noise with pauses, a swelling sine, a sine in the second
                // channel only.
                1 => if (n / 7) % 3 == 0 { 0.0 } else { random.value() },
                2 => sine(n) * (0.99 + 0.01 * n as f64 / length as f64),
                3 => sine(n) * channel as f64,
                // Clicks: at both ends, and anywhere.
                4 => if n == 0 || n + 1 == length { -1.0 } else { 0.0 },
                _ => if random.below(20) == 0 { random.value().signum() } else { 0.01 * random.value() },
            });
            let expected = true_peak_by_definition(&samples, channels, bits);
            let got = meter(&samples, channels, 48000, bits, &mut random).true_peak.finish();
            assert_eq!(got.to_bits(), expected.to_bits(), "round {round}: kind {kind}, {length} frames, {channels} channels, {bits} bits");
        }
    }

    /// A group is calculated because of samples that lie beside it: the peak is
    /// in a level with a rough part next to it, at every distance from the ends
    /// of the groups, and elsewhere there is a smooth sound that is louder than
    /// the level itself.
    #[test]
    fn samples_in_front_of_a_group_and_behind_it_can_make_its_peak() {
        let slope = |from: f64, to: f64, part: f64| from + (to - from) * (1.0 - (std::f64::consts::PI * part).cos()) / 2.0;
        for level in 60..60 + GROUP {
            let mut samples = sound(320 + level + 50, 1, 24, |n, _| 0.5 * match n {
                0..200 => slope(0.0, 1.04, n as f64 / 200.0),
                200..320 => slope(1.04, 1.0, (n - 200) as f64 / 120.0),
                _ => match n - 320 {
                    n if n < level => 1.0,
                    n if n < level + 8 => if (n - level) % 2 == 0 { 0.4 } else { -0.4 },
                    _ => 0.0,
                },
            });
            for direction in ["behind", "in front"] {
                let expected = true_peak_by_definition(&samples, 1, 24);
                assert!(expected > 0.5 * 1.06, "{expected}");
                let got = meter(&samples, 1, 48000, 24, &mut Random(9)).true_peak.finish();
                assert_eq!(got.to_bits(), expected.to_bits(), "{direction} a level of {level}");
                samples.reverse();
            }
        }
    }

    /// The bound is right, and no smaller one would be: there are samples whose
    /// value between two of them reaches it (specification §2.2.1).
    #[test]
    fn the_bound_of_a_value_between_two_samples_can_be_reached() {
        let mut random = Random(2);
        let TruePeak { filter, between: Between { line, bend, .. }, .. } = TruePeak::new(1.0);
        let mut largest = (0.0f64, 0.0f64);
        for phase in 0..3 {
            let taps = filter.map(|taps| taps[phase].0 * taps[phase].1);
            let sum = |x: &[f64; TAPS]| taps.iter().zip(x).map(|(tap, x)| tap * x).sum::<f64>();
            // Behind the last sample of a sound only these are not 0.
            assert!(taps[..15].iter().map(|tap| tap.abs()).sum::<f64>() < 0.55);
            let (line, bend) = bounds(&taps);
            largest = (largest.0.max(line), largest.1.max(bend));
            // Samples from the two in the middle and the second differences.
            let samples = |middle: [f64; 2], differences: &[f64; TAPS]| {
                let mut x = [0.0; TAPS];
                [x[15], x[16]] = middle;
                for i in 16..31 {
                    x[i + 1] = differences[i] + 2.0 * x[i] - x[i - 1];
                }
                for i in (1..16).rev() {
                    x[i - 1] = differences[i] + 2.0 * x[i] - x[i + 1];
                }
                x
            };
            // What each second difference alone contributes says which sign is
            // the worst.
            let mut worst = [0.0; TAPS];
            for i in 1..31 {
                let mut one = [0.0; TAPS];
                one[i] = 1.0;
                worst[i] = sum(&samples([0.0; 2], &one)).signum();
            }
            let middle = [[1.0, 0.0], [0.0, 1.0]].map(|middle| sum(&samples(middle, &[0.0; TAPS])).signum());
            assert!((sum(&samples(middle, &[0.0; TAPS])) - line).abs() < 1e-12, "{line} is not reached");
            assert!((sum(&samples([0.0; 2], &worst)) - bend).abs() < 1e-12, "{bend} is not reached");
            for _ in 0..1000 {
                let middle = [random.value(), random.value()];
                let differences = std::array::from_fn(|_| random.value());
                let most = line * middle[0].abs().max(middle[1].abs()) + bend * differences[1..31].iter().fold(0.0, |a: f64, d| a.max(d.abs()));
                assert!(sum(&samples(middle, &differences)).abs() <= most + 1e-9);
            }
        }
        assert!((largest.0 - line as f64).abs() < 1e-6 && (largest.1 - bend as f64).abs() < 1e-6);
    }

    #[test]
    fn the_extremes_of_a_block_are_those_of_its_samples() {
        let mut random = Random(3);
        for round in 0..2000 {
            // One value is larger than all others, at every place in turn.
            let mut x: [f32; GROUP + 2] = std::array::from_fn(|_| 0.1 * random.value() as f32);
            x[round % (GROUP + 2)] *= 20.0;
            let largest = x[..GROUP + 1].iter().fold(0.0, |a: f32, x| a.max(x.abs()));
            let difference = x.windows(3).fold(0.0, |a: f32, x| a.max((x[0] - 2.0 * x[1] + x[2]).abs()));
            assert_eq!(extremes(&x), [largest, difference], "round {round}");
        }
    }

    /// §2.1 and §2.3: a value for every hop from which on the sound is long
    /// enough. The energies are whole numbers, whose sums are exact.
    #[test]
    fn blocks_and_windows_are_the_sums_of_the_specification() {
        let mut random = Random(4);
        // At some low rates the ends of blocks and windows fall together.
        for rate in (1..=130).chain([8000, 11025, 22050, 44100, 48000]) {
            let of = |seconds: f64| (seconds * rate as f64).round() as usize;
            for frames in [0, 1, 2, 5, of(0.4), of(0.4) + 1, of(3.0), of(3.1), of(3.45), of(5.0)] {
                let energies: Vec<u32> = (0..frames).map(|_| random.below(1000) as u32).collect();
                let mut energy = Energy::new(rate as f64);
                let mut at = 0;
                while at < frames {
                    assert!(energy.left > 0, "{rate} Hz: a piece without frames");
                    let count = energy.left.min(1 + random.below(500)).min((frames - at) as u64) as usize;
                    // In one channel or in the other.
                    energy.open[at % 2] += energies[at..at + count].iter().sum::<u32>() as f64;
                    energy.advance(count as u64);
                    at += count;
                }
                assert_eq!(energy.total(), energies.iter().sum::<u32>() as f64);
                for length in [of(0.4), of(3.0)].into_iter().filter(|&length| length > 0) {
                    let hop = of(0.1).checked_sub(1).map_or(usize::MAX, |hop| hop + 1);
                    let expected: Vec<f64> = (0..=frames.saturating_sub(length))
                        .step_by(hop)
                        .filter(|start| start + length <= frames)
                        .map(|start| energies[start..start + length].iter().sum::<u32>() as f64 / length as f64)
                        .collect();
                    assert_eq!(energy.means(length as u64), expected, "{rate} Hz, {frames} frames, {length}");
                }
            }
        }
    }

    /// §2.1 and §2.3 as written: every block and window is added up on its own.
    /// Integrated, LRA, and the largest Momentary and Short-term values.
    fn by_definition(samples: &[i32], channels: usize, rate: u32, bits: u16) -> [Option<f64>; 4] {
        let step = 1.0 / (1u64 << (bits - 1)) as f64;
        let weighted = [0, 1].map(|channel| {
            let (mut first, mut second) = k_weight_filters(rate as f64);
            let samples = samples.iter().skip(channel).step_by(channels).filter(|_| channel < channels);
            samples.map(|&x| second.process(first.process([x as f64 * step, 0.0]))[0]).collect::<Vec<f64>>()
        });
        let frames = samples.len() / channels;
        let [hop, block, window] = [0.1, 0.4, 3.0].map(|seconds| (seconds * rate as f64).round() as usize);
        let z = |start: usize, length: usize| -> f64 {
            let squares = |x: &Vec<f64>| x[start..start + length].iter().map(|x| x * x).sum::<f64>();
            weighted[..channels].iter().map(|x| squares(x) / length as f64).sum()
        };
        let all = |length: usize| (0..).map(|i| i * hop).take_while(|start| start + length <= frames).map(|start| z(start, length)).collect();
        let blocks: Vec<f64> = if frames < block { vec![z(0, frames)] } else { all(block) };
        let above = |gate: f64| {
            let kept: Vec<f64> = blocks.iter().copied().filter(|&z| loudness(z) > -70.0 && loudness(z) > gate).collect();
            (!kept.is_empty()).then(|| loudness(kept.iter().sum::<f64>() / kept.len() as f64))
        };
        let absolute = above(-70.0);
        let short: Vec<f64> = all(window).into_iter().map(loudness).collect();
        let range = absolute.and_then(|absolute| {
            let mut kept: Vec<f64> = short.iter().copied().filter(|&l| l > -70.0 && l > absolute - 20.0).collect();
            kept.sort_by(f64::total_cmp);
            let at = |p: f64| {
                let position = p / 100.0 * (kept.len() - 1) as f64;
                let (below, above) = (kept[position.floor() as usize], kept[position.ceil() as usize]);
                below + (above - below) * position.fract()
            };
            (!kept.is_empty()).then(|| at(95.0) - at(10.0))
        });
        let largest = |values: &mut dyn Iterator<Item = f64>| values.filter(|l| l.is_finite()).reduce(f64::max);
        [absolute.and_then(|all| above(all - 10.0)), range, largest(&mut blocks.iter().map(|&z| loudness(z))), largest(&mut short.iter().copied())]
    }

    /// Passages between which both gates decide, of loudness from 0 to -90 dBFS.
    #[test]
    fn the_measurement_is_that_of_the_specification() {
        let mut random = Random(8);
        let mut seen = [0; 4];
        for round in 0..100 {
            let channels = 1 + random.below(2) as usize;
            let (rate, bits) = (random.one_of(&[1000, 4410, 8000, 11025]), random.one_of(&[16, 24, 32]));
            // A block or a window, and up to two frames more.
            let length = (random.one_of(&[0.2, 0.4, 3.0, 8.0, 12.0]) * rate as f64) as usize + random.below(3) as usize;
            let volumes: [f64; 8] = std::array::from_fn(|_| 10f64.powf(-4.5 * (random.value() + 1.0) / 2.0));
            let samples = sound(length, channels, bits, |n, channel| {
                volumes[n * 4 / length * channels + channel] * random.value()
            });
            let measured = meter(&samples, channels, rate, bits, &mut random).finish();
            let values = [measured.integrated_lufs, measured.lra_lu, measured.momentary_max_lufs, measured.shortterm_max_lufs];
            for (i, (got, expected)) in values.into_iter().zip(by_definition(&samples, channels, rate, bits)).enumerate() {
                assert_eq!(got.is_some(), expected.is_some(), "round {round}, value {i}");
                assert!(got.zip(expected).is_none_or(|(a, b)| (a - b).abs() < 1e-9), "round {round}, value {i}: {got:?} {expected:?}");
                seen[i] += got.is_some() as u32;
            }
        }
        assert!(seen.iter().all(|&count| count > 20), "{seen:?}");
    }

    /// However the sound is divided, the energies are the same to the last bit,
    /// and each channel has a filter of its own.
    #[test]
    fn the_energy_does_not_depend_on_the_parts_and_adds_up_over_the_channels() {
        let mut random = Random(5);
        for (rate, length) in [(48000, 100_000), (11025, 40_000), (7, 300)] {
            let samples = sound(length, 2, 16, |_, channel| 0.3 * (channel + 1) as f64 * random.value());
            let one = |channel: usize| samples.iter().skip(channel).step_by(2).copied().collect::<Vec<i32>>();
            let mut whole = Meter::new(2, rate, 16);
            whole.push(&samples);
            let parts = meter(&samples, 2, rate, 16, &mut random).energy;
            assert_eq!((&parts.pieces, parts.open), (&whole.energy.pieces, whole.energy.open), "{rate} Hz");
            let [left, right] = [0, 1].map(|channel| meter(&one(channel), 1, rate, 16, &mut random).energy);
            let added: Vec<f64> = left.pieces.iter().zip(&right.pieces).map(|(a, b)| a + b).collect();
            assert_eq!(parts.pieces, added, "{rate} Hz");
        }
    }

    #[test]
    fn what_cannot_be_measured_is_none_and_has_a_reason() {
        let mut random = Random(6);
        let mut of = |samples: &[i32]| meter(samples, 1, 48000, 16, &mut random).finish();
        for (samples, reason) in [
            (vec![], "no audio samples present"),
            (vec![0; 48000], "input is digital silence; loudness is not measurable"),
        ] {
            let m = of(&samples);
            let values = [m.integrated_lufs, m.true_peak_dbtp, m.sample_peak_dbfs, m.lra_lu, m.momentary_max_lufs, m.shortterm_max_lufs];
            assert_eq!((values, m.note.as_deref()), ([None; 6], Some(reason)));
        }
        // One step of 16 bits is -90 dBFS.
        let m = of(&(0..48000).map(|n| n % 2).collect::<Vec<i32>>());
        assert_eq!((m.integrated_lufs, m.lra_lu), (None, None));
        assert_eq!(m.note.as_deref(), Some("all blocks at or below the -70 LUFS absolute gate"));
        assert!(m.sample_peak_dbfs.is_some_and(|peak| (peak + 90.31).abs() < 0.01));
        // Shorter than a block, and shorter than a window.
        let m = of(&sound(10_000, 1, 16, |n, _| 0.5 * (n as f64 / 7.6).sin()));
        assert!(m.integrated_lufs.is_some_and(|l| (-10.0..-8.0).contains(&l)));
        assert_eq!((m.momentary_max_lufs, m.shortterm_max_lufs, m.lra_lu), (m.integrated_lufs, None, None));
    }

    #[test]
    fn sound_that_has_ended_does_not_slow_the_filter_down() {
        let mut meter = Meter::new(1, 48000, 16);
        meter.push(&[32767]);
        for _ in 0..400 {
            meter.push(&[0; 480]);
        }
        let left = meter.weighting.iter().flat_map(|filter| filter.y.as_flattened());
        assert!(left.copied().all(|y| y == 0.0), "it still calculates with subnormal numbers");
    }

    #[test]
    fn lra_handles_nan_and_infinite_without_panicking() {
        let values = vec![
            -20.0, -22.5, -18.3, -25.0, -30.0, -40.0,
            f64::NAN, f64::INFINITY, f64::NEG_INFINITY,
        ];
        let l_abs = -24.0;

        let result = lra_from_shortterm(&values, l_abs);

        match result {
            Some(v) => assert!(v.is_finite(), "expected finite LRA, got {}", v),
            None => panic!("expected Some(finite) LRA from mixed sane/nonfinite values"),
        }
    }

    #[test]
    fn lra_all_nonfinite_returns_none() {
        let values = vec![f64::NAN, f64::INFINITY, f64::NEG_INFINITY];
        let l_abs = -24.0;

        let result = lra_from_shortterm(&values, l_abs);

        assert!(result.is_none(), "expected None when every value is non-finite");
    }

    /// Tables 1 and 2 of BS.1770 Annex 1 (48 kHz), as b0, b1, b2, a1, a2.
    const BS1770_STAGE1: [f64; 5] =
        [1.53512485958697, -2.69169618940638, 1.19839281085285, -1.69065929318241, 0.73248077421585];
    const BS1770_STAGE2: [f64; 5] = [1.0, -2.0, 1.0, -1.99004745483398, 0.99007225036621];

    /// Response of the K-weighting at half the sample rate for an input of
    /// alternating sign, that is the passband gain of its second stage times
    /// the shelf gain of the first (loudness specification §3.2).
    fn gain_at_half_rate(rate: f64) -> f64 {
        let (mut s1, mut s2) = k_weight_filters(rate);
        let mut y = [0.0; 2];
        for i in 0..rate as usize {
            y = s2.process(s1.process(if i % 2 == 0 { [1.0, -1.0] } else { [-1.0, 1.0] }));
        }
        assert_eq!(y[0], -y[1]);
        y[0].abs()
    }

    #[test]
    fn k_weighting_has_the_gain_of_the_bs1770_tables_at_every_rate() {
        let gain = |t: [f64; 5]| (t[0] - t[1] + t[2]) / (1.0 - t[3] + t[4]);
        let table = gain(BS1770_STAGE1) * gain(BS1770_STAGE2);
        for rate in [8000.0, 22050.0, 32000.0, 44100.0, 48000.0, 96000.0, 192000.0] {
            let got = gain_at_half_rate(rate);
            assert!((got - table).abs() < 1e-9, "{} Hz: {} instead of {}", rate, got, table);
        }
    }

    #[test]
    fn k_weighting_at_48_khz_is_the_filter_of_the_bs1770_tables() {
        // The impulse response of the tables' two biquads, sample by sample.
        let (mut s1, mut s2) = k_weight_filters(48000.0);
        let new = |t: [f64; 5]| Biquad::new(t[0], t[1], t[2], t[3], t[4]);
        let (mut t1, mut t2) = (new(BS1770_STAGE1), new(BS1770_STAGE2));
        for i in 0..4800 {
            let x = if i == 0 { [1.0, 0.0] } else { [0.0, 0.0] };
            let (got, want) = (s2.process(s1.process(x)), t2.process(t1.process(x)));
            assert!((got[0] - want[0]).abs() < 1e-12, "sample {}: {} instead of {}", i, got[0], want[0]);
        }
    }

    /// BS.1770 Annex 1: a full-scale 997 Hz sine in one channel reads -3.01 LKFS.
    #[test]
    fn full_scale_997_hz_sine_reads_minus_3_01() {
        for rate in [32000u32, 44100, 48000, 96000] {
            let step = 2.0 * std::f64::consts::PI * 997.0 / rate as f64;
            let samples = sound(rate as usize, 1, 24, |i, _| (i as f64 * step).sin());
            let measured = meter(&samples, 1, rate, 24, &mut Random(7)).finish();
            let got = measured.integrated_lufs.expect("a measurable signal");
            assert!((got + 3.01).abs() < 0.01, "{} Hz: {} LUFS", rate, got);
        }
    }
}
