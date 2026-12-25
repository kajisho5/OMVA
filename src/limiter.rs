//! A limiter: multiplies a sound by a gain, and by less for about a millisecond
//! wherever its true peak would be above a limit. All channels get the same gain, so
//! that nothing moves to the side. Convert specification §4.6.

use crate::math::{from_decibels, log10};
use crate::measure::loudness::{extremes, Between, GROUP};
use std::collections::VecDeque;

/// The gain 1 as an integer. Sums of integers are exact, in any order and for any
/// length.
const ONE: u32 = 1 << 30;

/// The gains that lie around a position: how far one mean of them reaches to each
/// side, in samples per second. Three means follow each other, so a peak has an
/// influence for 1.5 ms on each side of what surrounds it for another 1.5 ms.
const MEANS_PER_SECOND: u32 = 2000;

/// The least number of samples that this can be. What lies between two samples
/// depends on 32 of them. If the gain changed much within these, a peak could come
/// out above the limit although each sample got the gain that it needs.
const LEAST: usize = 12;

/// The sums of a window that moves on by one position 16 times. `sum` is the one in
/// front of them, `old` are the values that leave it, `new` those that come in. Each
/// result is exact if it is less than 2^64. What is in between can be negative, so
/// it is calculated modulo 2^64, all differences at once.
fn moved(sum: u64, old: &[u64; GROUP], new: &[u64; GROUP]) -> [u64; GROUP] {
    let mut sums = [0; GROUP];
    for i in 0..GROUP {
        sums[i] = new[i].wrapping_sub(old[i]);
    }
    let mut last = sum;
    for sum in &mut sums {
        last = last.wrapping_add(*sum);
        *sum = last;
    }
    sums
}

/// Three means that follow each other, as sums: each is the sum of the last results
/// of the one in front of it, of which there is always the same number, at least 16.
struct Means {
    /// What went into each of them. The windows begin at `at`.
    values: [Vec<u64>; 3],
    at: usize,
    width: usize,
    sums: [u64; 3],
}

impl Means {
    /// As if `value` had come in for ever.
    fn new(width: usize, value: u64) -> Means {
        let part = |power| value * (width as u64).pow(power);
        // Room for many groups, so that the windows seldom have to move back.
        let values = [0, 1, 2].map(|power| vec![part(power); width + 32 * GROUP]);
        Means { values, at: 0, width, sums: [1, 2, 3].map(part) }
    }

    fn next(&mut self, mut group: [u64; GROUP]) -> [u64; GROUP] {
        let (at, end) = (self.at, self.at + self.width);
        for (sum, values) in self.sums.iter_mut().zip(&mut self.values) {
            values[end..end + GROUP].copy_from_slice(&group);
            let old = values[at..].first_chunk().expect("a window has at least 16 values");
            group = moved(*sum, old, &group);
            *sum = group[GROUP - 1];
        }
        self.at += GROUP;
        if self.at + self.width + GROUP > self.values[0].len() {
            self.values.iter_mut().for_each(|values| values.copy_within(self.at.., 0));
            self.at = 0;
        }
        group
    }
}

/// Turns the gains that single samples need into gains without steps.
struct Envelope {
    /// How far a mean reaches to each side.
    half: usize,
    position: u64,
    /// Those of the last gains that can still be the smallest one of a window, with
    /// their positions, in ascending order. Those of 1 are left out.
    smallest: VecDeque<(u64, u32)>,
    means: Means,
    /// The last sum if all gains are 1.
    whole: u64,
}

impl Envelope {
    fn new(half: usize) -> Envelope {
        let means = Means::new(2 * half + 1, ONE as u64);
        Envelope { half, position: 0, smallest: VecDeque::new(), whole: means.sums[2], means }
    }

    /// So many positions behind its own the gain for one is known.
    fn delay(&self) -> usize {
        6 * self.half
    }

    /// Takes the gains that the next positions need at most. Returns those for the
    /// positions `delay()` in front of them, as parts of `whole`: means of the
    /// smallest gains around each position nearby. The window of each of these
    /// includes the position itself, so the mean is not above what it needs.
    fn next(&mut self, needs: [u32; GROUP]) -> [u64; GROUP] {
        let smallest = needs.map(|need| self.smallest_with(need) as u64);
        self.means.next(smallest)
    }

    /// The smallest gain of the window that ends with this one.
    fn smallest_with(&mut self, need: u32) -> u32 {
        let width = 6 * self.half as u64 + 1;
        if self.smallest.front().is_some_and(|first| first.0 + width <= self.position) {
            self.smallest.pop_front();
        }
        if need < ONE {
            while self.smallest.back().is_some_and(|last| last.1 >= need) {
                self.smallest.pop_back();
            }
            self.smallest.push_back((self.position, need));
        }
        self.position += 1;
        self.smallest.front().map_or(ONE, |first| first.1)
    }

    /// Whether `next` would return gains of 1 for positions that need nothing, and be
    /// as before. The last sum is whole only if all that went into it was, the newest
    /// of these is the sum in front of it, and so on. So the smallest gain is 1 too.
    fn is_at_rest(&self) -> bool {
        self.means.sums[2] == self.whole
    }
}

/// What a limiter did.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Limited {
    /// The largest number of decibels by which the sound was lowered. At least 0.
    pub reduction: f64,
    /// For how many samples of each channel it was lowered by more than 0.1 dB.
    pub samples: u64,
}

pub struct Limiter {
    between: Between,
    factor: f64,
    /// The factor for a sample is this one times its gain, unless that is 1.
    unit: f64,
    /// Peaks of the input up to this one need nothing.
    threshold: f32,
    /// The samples of each channel that are still needed, from the same position on.
    samples: Vec<Vec<f32>>,
    /// How many of these lie in front of the next output, and of the next position
    /// whose peak is not known. In front of the sound there are 16 of 0.
    output: usize,
    seen: usize,
    /// For each channel the extremes of the group in front of `seen`, of the one there
    /// and of the one behind it.
    blocks: Vec<[[f32; 2]; 3]>,
    has_blocks: bool,
    envelope: Envelope,
    /// How many gains belong to positions in front of the sound.
    early: usize,
    /// How many samples of each channel came in and did not go out.
    left: u64,
    lowest: u64,
    lowered: u64,
    /// Gains below this one lower the sound by more than 0.1 dB.
    audible: u64,
}

impl Limiter {
    /// The sound gets the `gain`, and no peak above `limit`. Both are in decibels.
    pub fn new(channels: usize, sample_rate: u32, gain: f64, limit: f64) -> Limiter {
        let envelope = Envelope::new(LEAST.max((sample_rate / MEANS_PER_SECOND) as usize));
        let factor = from_decibels(gain);
        Limiter {
            between: Between::new(),
            factor,
            unit: factor / envelope.whole as f64,
            // The margin is larger than all errors of single precision together.
            threshold: (from_decibels(limit - gain) * (1.0 - 1e-5)) as f32,
            samples: vec![vec![0.0; GROUP]; channels],
            output: GROUP,
            seen: GROUP,
            blocks: vec![[[0.0; 2]; 3]; channels],
            has_blocks: false,
            early: envelope.delay(),
            lowest: envelope.whole,
            audible: (from_decibels(-0.1) * envelope.whole as f64) as u64,
            envelope,
            left: 0,
            lowered: 0,
        }
    }

    /// Takes the next samples of all channels, as many of each. `output` gets those
    /// that are ready, which can be none.
    pub fn push(&mut self, samples: &[&[f32]], output: &mut [Vec<f32>]) {
        self.left += samples.first().map_or(0, |samples| samples.len()) as u64;
        self.take(samples, output);
    }

    /// The rest of the samples, and what was done to all of them.
    pub fn finish(mut self, output: &mut [Vec<f32>]) -> Limited {
        let silence = vec![0.0; self.envelope.delay() + 4 * GROUP];
        self.take(&vec![&silence[..]; self.samples.len()], output);
        let quotient = self.envelope.whole as f64 / self.lowest as f64;
        Limited { reduction: 20.0 * log10(quotient), samples: self.lowered }
    }

    fn take(&mut self, samples: &[&[f32]], output: &mut [Vec<f32>]) {
        for (channel, samples) in self.samples.iter_mut().zip(samples) {
            channel.extend(*samples);
        }
        output.iter_mut().for_each(Vec::clear);
        // A group needs the 16 samples in front of it and the 34 behind its first.
        while self.samples[0].len() >= self.seen + 2 * GROUP + 2 {
            let peaks = self.peaks();
            if peaks.is_none() && self.envelope.is_at_rest() {
                self.put(None, output);
            } else {
                let needs = peaks.unwrap_or([0.0; GROUP]).map(|peak| match peak > self.threshold {
                    true => (self.threshold as f64 / peak as f64 * ONE as f64) as u32,
                    false => ONE,
                });
                let gains = self.envelope.next(needs);
                self.put(Some(gains), output);
            }
            self.seen += GROUP;
        }
        let done = self.output.min(self.seen - GROUP);
        self.samples.iter_mut().for_each(|channel| drop(channel.drain(..done)));
        (self.output, self.seen) = (self.output - done, self.seen - done);
    }

    /// For each position of the next group the largest absolute value of its samples
    /// and of what lies between them and the next ones. Those that need nothing can be
    /// 0. `None` if none needs anything.
    fn peaks(&mut self) -> Option<[f32; GROUP]> {
        let mut peaks = None;
        for (channel, blocks) in self.samples.iter().zip(&mut self.blocks) {
            let around = &channel[self.seen - GROUP..];
            let extremes_of = |block: usize| extremes(&around[block * GROUP..(block + 1) * GROUP + 2]);
            *blocks = match self.has_blocks {
                true => [blocks[1], blocks[2], extremes_of(2)],
                false => [0, 1, 2].map(extremes_of),
            };
            if self.between.bound(blocks) <= self.threshold {
                continue;
            }
            let peaks = peaks.get_or_insert([0.0f32; GROUP]);
            for (peak, sample) in peaks.iter_mut().zip(&around[GROUP..]) {
                *peak = peak.max(sample.abs());
            }
            for values in self.between.group(&around[1..]) {
                peaks.iter_mut().zip(values).for_each(|(peak, value)| *peak = peak.max(value.abs()));
            }
        }
        self.has_blocks = true;
        peaks
    }

    /// The next samples of each channel go out. `None` means that all gains are 1.
    fn put(&mut self, gains: Option<[u64; GROUP]>, output: &mut [Vec<f32>]) {
        // The first gains belong to positions in front of the sound.
        let first = self.early.min(GROUP);
        self.early -= first;
        let count = (GROUP - first).min(self.left.min(GROUP as u64) as usize);
        let samples = self.output..self.output + count;
        self.output += count;
        self.left -= count as u64;
        let Some(gains) = gains else {
            for (output, channel) in output.iter_mut().zip(&self.samples) {
                output.extend(channel[samples.clone()].iter().map(|&sample| (sample as f64 * self.factor) as f32));
            }
            return;
        };
        let mut factors = [self.factor; GROUP];
        for (factor, &gain) in factors.iter_mut().zip(&gains[first..first + count]) {
            self.lowest = self.lowest.min(gain);
            self.lowered += (gain < self.audible) as u64;
            if gain != self.envelope.whole {
                // A signed number becomes a real one in a single step.
                *factor = gain as i64 as f64 * self.unit;
            }
        }
        for (output, channel) in output.iter_mut().zip(&self.samples) {
            let samples = channel[samples.clone()].iter().zip(&factors);
            output.extend(samples.map(|(&sample, &factor)| (sample as f64 * factor) as f32));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::measure::loudness::Meter;
    use crate::test_files::Random;

    fn uniform(random: &mut Random) -> f32 {
        random.below(2_000_001) as f32 / 1e6 - 1.0
    }

    /// The specification: the smallest gain within 3 `half` of each position, and
    /// three means of these, each over `half` positions to both sides.
    fn by_definition(needs: &[u32], half: usize) -> Vec<u64> {
        // Far enough beyond both ends that nothing there matters.
        let far = 8 * half;
        let mut values = vec![ONE as u64; far];
        values.extend(needs.iter().map(|&need| need as u64));
        values.resize(needs.len() + 2 * far, ONE as u64);
        let around = |values: &[u64], reach: usize, of: fn(&[u64]) -> u64, outside: u64| -> Vec<u64> {
            let inside = |at: usize| at >= reach && at + reach < values.len();
            (0..values.len()).map(|at| if inside(at) { of(&values[at - reach..=at + reach]) } else { outside }).collect()
        };
        let mut whole = ONE as u64;
        values = around(&values, 3 * half, |window| *window.iter().min().unwrap(), whole);
        for _ in 0..3 {
            whole *= 2 * half as u64 + 1;
            values = around(&values, half, |window| window.iter().sum(), whole);
        }
        values[far..far + needs.len()].to_vec()
    }

    #[test]
    fn the_gains_are_those_of_the_specification_and_low_enough() {
        let mut random = Random(5);
        for round in 0..300 {
            let half = 8 + round % 6;
            let mut envelope = Envelope::new(half);
            let few = 1 + random.below(12);
            let needs: Vec<u32> = (0..random.below(300)).map(|_| if random.below(few) == 0 { random.below(ONE as u64 + 1) as u32 } else { ONE }).collect();
            let delay = envelope.delay();
            let mut all = needs.clone();
            all.resize((needs.len() + delay).next_multiple_of(GROUP), ONE);
            let gains = all.as_chunks().0.iter().flat_map(|group| envelope.next(*group));
            let gains: Vec<u64> = gains.skip(delay).take(needs.len()).collect();
            assert_eq!(gains, by_definition(&needs, half));
            let width = (2 * half as u64 + 1).pow(3);
            assert!(gains.iter().zip(&needs).all(|(gain, need)| *gain <= *need as u64 * width));
            let lowest = needs.iter().copied().min().unwrap_or(ONE) as u64 * width;
            assert!(gains.iter().all(|gain| *gain >= lowest));
        }
    }

    /// Limits a sound that comes in parts of any length.
    fn limited(sound: &[Vec<f32>], rate: u32, gain: f64, limit: f64, random: &mut Random) -> (Vec<Vec<f32>>, Limited) {
        let mut limiter = Limiter::new(sound.len(), rate, gain, limit);
        let mut result = vec![Vec::new(); sound.len()];
        let mut output = result.clone();
        let mut collect = |output: &[Vec<f32>]| result.iter_mut().zip(output).for_each(|(all, new)| all.extend(new));
        let mut at = 0;
        while at < sound[0].len() {
            let count = (random.below(3000) as usize).min(sound[0].len() - at);
            limiter.push(&sound.iter().map(|channel| &channel[at..at + count]).collect::<Vec<_>>(), &mut output);
            collect(&output);
            at += count;
        }
        let what = limiter.finish(&mut output);
        collect(&output);
        (result, what)
    }

    fn true_peak(sound: &[Vec<f32>], rate: u32) -> f64 {
        let mut meter = Meter::new(sound.len(), rate, 32);
        let frames = (0..sound[0].len()).flat_map(|i| sound.iter().map(move |channel| (channel[i] as f64 * 2147483648.0 / 16.0) as i32));
        meter.push(&frames.collect::<Vec<_>>());
        meter.finish().true_peak_dbtp.map_or(f64::NEG_INFINITY, |peak| peak + 20.0 * log10(16.0))
    }

    /// Noise, tones with their peaks between the samples, and single samples.
    fn sounds(random: &mut Random) -> Vec<Vec<Vec<f32>>> {
        let length = 9000;
        let noise = (0..2).map(|_| (0..length).map(|i| uniform(random) * if i / 1500 % 2 == 0 { 0.9 } else { 0.1 }).collect()).collect();
        let tone = |phase: f64| (0..length).map(|i| (0.9 * crate::math::sin_pi(i as f64 / 2.0 + phase)) as f32).collect();
        let mut clicks = vec![vec![0.0f32; length]; 2];
        for (channel, at) in [(0, 0), (1, 700), (0, 1400), (0, 1401), (0, 3000), (1, length - 1)] {
            clicks[channel][at] = if at % 2 == 0 { 1.0 } else { -1.0 };
        }
        // Beside a louder one.
        clicks[1][3000] = 0.8;
        vec![noise, vec![tone(0.25)], clicks]
    }

    #[test]
    fn no_peak_is_above_the_limit_and_the_rest_only_gets_the_gain() {
        let mut random = Random(6);
        for rate in [8000, 22050, 44100, 96000] {
            for sound in sounds(&mut random) {
                for (gain, limit) in [(0.0, -6.0), (9.0, -1.0), (-20.0, -23.5), (3.0, 12.0)] {
                    let (result, what) = limited(&sound, rate, gain, limit, &mut random);
                    let before = true_peak(&sound, rate) + gain;
                    let after = true_peak(&result, rate);
                    assert!(after <= limit + 0.001, "{after} instead of {limit}");
                    assert!((what.reduction - (before - limit).max(0.0)).abs() < 0.02, "{what:?}: {before} to {limit}");
                    assert_eq!(result.iter().map(Vec::len).collect::<Vec<_>>(), sound.iter().map(Vec::len).collect::<Vec<_>>());
                    // All channels have the same gain, and none is lowered more
                    // than the highest peak needs.
                    let factor = from_decibels(gain);
                    let least = from_decibels(-what.reduction) * factor;
                    let mut lowered = 0;
                    for i in 0..result[0].len() {
                        let gains: Vec<f64> = (0..sound.len()).filter(|&c| sound[c][i] != 0.0).map(|c| result[c][i] as f64 / sound[c][i] as f64).collect();
                        assert!(gains.iter().all(|gain| *gain <= factor * 1.0001 && *gain >= least * 0.9999), "{gains:?}");
                        assert!(gains.windows(2).all(|pair| (pair[0] / pair[1] - 1.0).abs() < 1e-3));
                        lowered += gains.first().is_some_and(|gain| *gain < factor * from_decibels(-0.1)) as u64;
                    }
                    assert!(what.samples >= lowered && (what.reduction > 0.1) == (what.samples > 0));
                }
            }
        }
    }

    /// Far from a peak nothing changes, and the gain moves in small steps.
    #[test]
    fn a_peak_is_lowered_only_around_itself() {
        let mut sound = vec![vec![0.25f32; 4800]];
        sound[0][2400] = 1.0;
        let (result, what) = limited(&sound, 48000, 0.0, -6.0, &mut Random(7));
        let gains: Vec<f64> = result[0].iter().zip(&sound[0]).map(|(after, before)| *after as f64 / *before as f64).collect();
        let changed: Vec<usize> = (0..4800).filter(|&i| gains[i] < 1.0).collect();
        // 3 ms to each side, and one sample for the values between two.
        assert!(changed[0] >= 2400 - 145 - 4 && *changed.last().unwrap() <= 2400 + 145 + 4, "{} to {:?}", changed[0], changed.last());
        assert!(gains.windows(2).all(|pair| (pair[0] - pair[1]).abs() < 0.02));
        assert!((what.reduction - 6.0).abs() < 0.2 && (100..300).contains(&what.samples), "{what:?}");
    }

    #[test]
    fn the_shortest_sounds_are_complete() {
        for length in 0..70 {
            for rate in [8000, 48000] {
                let sound = vec![(0..length).map(|i| if i % 3 == 0 { 0.9 } else { -0.5 }).collect::<Vec<f32>>(); 2];
                let (result, _) = limited(&sound, rate, 6.0, -1.0, &mut Random(length + 1));
                assert_eq!(result[0].len(), length as usize);
                assert!(length == 0 || true_peak(&result, rate) <= -0.99);
            }
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// Exact arithmetic gives the same sums, if they are less than 2^64.
    #[kani::proof]
    fn a_window_moves_on_exactly() {
        let sum: u64 = kani::any();
        let (old, new): ([u64; GROUP], [u64; GROUP]) = kani::any();
        let sums = moved(sum, &old, &new);
        let mut exact = sum as i128;
        for i in 0..GROUP {
            exact += new[i] as i128 - old[i] as i128;
            kani::assume((0..=u64::MAX as i128).contains(&exact));
            assert_eq!(sums[i] as i128, exact);
        }
    }

    /// No sum reaches 2^63, whatever gains come in, up to 768 kHz.
    #[kani::proof]
    fn the_sums_have_room() {
        let width: u64 = kani::any();
        kani::assume(width <= 2 * (768_000 / MEANS_PER_SECOND as u64) + 1);
        let most = ONE as u64 * width * width * width;
        assert!(most <= i64::MAX as u64);
    }
}
