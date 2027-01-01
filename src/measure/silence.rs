//! Silent segments of sound (silence specification §2).
//!
//! A [`Detector`] takes the sound part by part and looks for the segments in two
//! ways, which have nothing in common but the samples.

use crate::math::log10;

/// An amplitude in dB relative to full scale; None for 0.
pub fn amp_to_dbfs(p: f64) -> Option<f64> {
    if p == 0.0 {
        None
    } else {
        Some(20.0 * log10(p))
    }
}

/// How many samples a duration in seconds has at least. 1.1 s at 48,000 Hz are
/// 52800.00000000001 in numbers of 64 bits, which must not become one sample more.
pub fn least_frames(duration: f64, rate: u32) -> u64 {
    (duration * rate as f64 * (1.0 - 1e-15)).ceil() as u64
}

/// Silence of at least the minimum length: the first frame, the one behind the
/// last, and the largest amplitude in between.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
    pub start: u64,
    pub end: u64,
    pub peak: f64,
}

/// The largest integer that an amplitude of up to `amplitude` allows, for
/// samples whose integers are divided by `scale`, a power of two up to 2^31.
/// `amplitude` is not negative.
fn largest_silent(amplitude: f64, scale: f64) -> u32 {
    // The product with a power of two is exact, and the conversion rounds down.
    (amplitude * scale) as u32
}

fn largest(samples: &[i32]) -> u32 {
    samples.iter().fold(0, |largest, x| largest.max(x.unsigned_abs()))
}

/// First scan: goes through blocks that are not longer than the shortest
/// segment. A silent run that begins and ends within such a block is too short,
/// so that only its first and its last loud frame matter.
struct Runs {
    limit: u32,
    /// The run that has not ended yet: its first frame, and the largest integer.
    open: Option<(u64, u32)>,
    /// What was found: first frame, frame behind the last, largest integer.
    found: Vec<(u64, u64, u32)>,
    /// The largest integer of all.
    peak: u32,
}

impl Runs {
    /// The longest block. A processor can keep it close at hand.
    const BLOCK: u64 = 1024;

    fn push(&mut self, samples: &[i32], channels: usize, at: u64, least: u64) {
        let length = least.min(Runs::BLOCK) as usize * channels;
        for (number, block) in samples.chunks(length).enumerate() {
            let at = at + (number * length / channels) as u64;
            let peak = largest(block);
            self.peak = self.peak.max(peak);
            if peak <= self.limit {
                let (_, highest) = self.open.get_or_insert((at, 0));
                *highest = peak.max(*highest);
                continue;
            }
            let is_loud = |frame: &[i32]| largest(frame) > self.limit;
            let first = block.chunks_exact(channels).position(is_loud).unwrap_or(0);
            let last = block.chunks_exact(channels).rposition(is_loud).unwrap_or(0);
            if let Some((start, highest)) = self.open.take() {
                self.end(start, at + first as u64, highest.max(largest(&block[..first * channels])), least);
            }
            let behind = &block[(last + 1) * channels..];
            if !behind.is_empty() {
                self.open = Some((at + last as u64 + 1, largest(behind)));
            }
        }
    }

    fn end(&mut self, start: u64, end: u64, peak: u32, least: u64) {
        if end - start >= least {
            self.found.push((start, end, peak));
        }
    }
}

/// Second scan: jumps ahead by the length of the shortest segment and looks
/// backwards for a loud frame. As long as there is one, no segment lies in front
/// of it, and what is in between need not be looked at. It compares the
/// amplitudes as §2.2 states it.
struct Gaps {
    amplitude: f64,
    scale: f64,
    /// The frame behind the last loud one that was found. All frames that were
    /// passed since are silent.
    free: u64,
    found: Vec<(u64, u64)>,
}

impl Gaps {
    fn push(&mut self, samples: &[i32], channels: usize, at: u64, least: u64) {
        let is_loud = |frame: &[i32]| frame.iter().any(|&x| (x as f64 / self.scale).abs() > self.amplitude);
        // The frames from `from` to the one in front of `to`.
        let frames = |from: u64, to: u64| samples[(from - at) as usize * channels..(to - at) as usize * channels].chunks_exact(channels);
        let end = at + (samples.len() / channels) as u64;
        let mut next = at;
        while next < end {
            // A segment that begins at `free` has all frames in front of this one.
            let needed = self.free.saturating_add(least).clamp(next, end);
            if let Some(loud) = frames(next, needed).rposition(is_loud) {
                self.free = next + loud as u64 + 1;
            } else if let Some(loud) = frames(needed, end).position(is_loud) {
                let stop = needed + loud as u64;
                self.found.push((self.free, stop));
                self.free = stop + 1;
            } else {
                return;
            }
            next = self.free;
        }
    }
}

pub struct Detector {
    channels: usize,
    scale: f64,
    /// The length of the shortest segment.
    least: u64,
    frames: u64,
    runs: Runs,
    gaps: Gaps,
}

/// What a [`Detector`] has found.
pub struct Silence {
    pub frames: u64,
    /// The largest amplitude of all.
    pub peak: f64,
    /// The segments that the first scan has found, and the beginnings and ends
    /// of those that the second one has found.
    pub segments: Vec<Segment>,
    pub rescan: Vec<(u64, u64)>,
}

impl Silence {
    /// Whether both scans have found the same.
    pub fn is_confirmed(&self) -> bool {
        self.segments.iter().map(|s| (s.start, s.end)).eq(self.rescan.iter().copied())
    }
}

impl Detector {
    /// The samples are integers of `bits` bits. A frame is silent if no channel
    /// exceeds `amplitude`, and a segment has at least `least` frames.
    pub fn new(channels: usize, bits: u16, amplitude: f64, least: u64) -> Detector {
        let scale = (1u64 << (bits - 1)) as f64;
        Detector {
            channels,
            scale,
            // A run has at least one frame.
            least: least.max(1),
            frames: 0,
            runs: Runs { limit: largest_silent(amplitude, scale), open: None, found: Vec::new(), peak: 0 },
            gaps: Gaps { amplitude, scale, free: 0, found: Vec::new() },
        }
    }

    /// Take the next frames. Their samples are interleaved.
    pub fn push(&mut self, samples: &[i32]) {
        self.runs.push(samples, self.channels, self.frames, self.least);
        self.gaps.push(samples, self.channels, self.frames, self.least);
        self.frames += (samples.len() / self.channels) as u64;
    }

    pub fn finish(mut self) -> Silence {
        if let Some((start, peak)) = self.runs.open {
            self.runs.end(start, self.frames, peak, self.least);
        }
        if self.frames - self.gaps.free >= self.least {
            self.gaps.found.push((self.gaps.free, self.frames));
        }
        let amplitude = |integer: u32| integer as f64 / self.scale;
        let segment = |&(start, end, peak): &(u64, u64, u32)| Segment { start, end, peak: amplitude(peak) };
        Silence {
            frames: self.frames,
            peak: amplitude(self.runs.peak),
            segments: self.runs.found.iter().map(segment).collect(),
            rescan: self.gaps.found,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_files::Random;

    /// §2.2 and §2.4 as written: frame by frame, with the amplitudes.
    fn by_definition(samples: &[i32], channels: usize, bits: u16, amplitude: f64, least: u64) -> Vec<Segment> {
        let value = |x: &i32| (*x as f64 / 2f64.powi(bits as i32 - 1)).abs();
        let frames: Vec<f64> = samples.chunks_exact(channels).map(|f| f.iter().map(value).fold(0.0, f64::max)).collect();
        let mut segments = Vec::new();
        let mut start = 0;
        while start < frames.len() {
            let end = start + frames[start..].iter().take_while(|&&v| v <= amplitude).count();
            if end > start && (end - start) as u64 >= least {
                let peak = frames[start..end].iter().fold(0.0, |a: f64, &b| a.max(b));
                segments.push(Segment { start: start as u64, end: end as u64, peak });
            }
            start = end + 1;
        }
        segments
    }

    /// Sound that is loud and silent in turn, passed in parts of any length.
    #[test]
    fn both_scans_find_what_the_definition_states() {
        let mut random = Random(7);
        let mut found = 0;
        for round in 0..3000 {
            let channels = 1 + random.below(2) as usize;
            let bits = random.one_of(&[8, 16, 24, 32]);
            let full = 1i64 << (bits - 1);
            let amplitude = random.one_of(&[0.0, 0.001, 0.0316, 0.5, 1.0]);
            let limit = (amplitude * full as f64) as i64;
            let least = random.one_of(&[0, 1, 2, 3, 10, 100, 1023, 1024, 1025, 3000, 1 << 40]);
            let mut samples = Vec::new();
            for _ in 0..random.below(12) {
                let most = random.one_of(&[3, 40, 1500, 4000]);
                let length = random.below(most) + 1;
                let is_loud = random.below(2) == 0;
                for _ in 0..length * channels as u64 {
                    // At the threshold and one step above it as often as not.
                    let size = match (is_loud, random.below(2)) {
                        (true, 0) => limit + 1,
                        (true, _) => limit + 1 + random.below(full as u64) as i64,
                        (false, 0) => limit,
                        (false, _) => random.below(limit as u64 + 1) as i64,
                    };
                    let value = if random.below(2) == 0 { size } else { -size };
                    samples.push(value.clamp(-full, full - 1) as i32);
                }
            }
            let mut detector = Detector::new(channels, bits, amplitude, least);
            let mut rest = &samples[..];
            while !rest.is_empty() {
                let most = random.one_of(&[1, 7, 1024, 5000]);
                let count = (1 + random.below(most) as usize).min(rest.len() / channels) * channels;
                detector.push(&rest[..count]);
                rest = &rest[count..];
            }
            let silence = detector.finish();
            let expected = by_definition(&samples, channels, bits, amplitude, least);
            assert_eq!(silence.segments, expected, "round {round}: {channels} channels, {bits} bits, {amplitude}, {least}");
            assert!(silence.is_confirmed(), "round {round}: {:?} instead of {expected:?}", silence.rescan);
            let largest = samples.iter().map(|x| x.unsigned_abs()).max().unwrap_or(0);
            assert_eq!((silence.frames, silence.peak), ((samples.len() / channels) as u64, largest as f64 / full as f64));
            found += expected.len();
        }
        assert!(found > 2000, "{found} segments");
    }

    /// The second scan stops at the last loud frame in front of the place that a
    /// segment would need, and never looks back behind it.
    #[test]
    fn the_second_scan_goes_from_one_loud_frame_to_the_next_that_matters() {
        let mut gaps = Gaps { amplitude: 0.001, scale: 32768.0, free: 0, found: Vec::new() };
        // Loud at 10, 60 and 99, and silent from there on.
        let samples: Vec<i32> = (0..300).map(|i| if [10, 60, 99].contains(&i) { 20_000 } else { 0 }).collect();
        for (part, free) in [(0..100, 100), (100..150, 100), (150..300, 100)] {
            gaps.push(&samples[part.clone()], 1, part.start as u64, 100);
            assert_eq!((gaps.free, gaps.found.len()), (free, 0), "{part:?}");
        }
        gaps.push(&[20_000], 1, 300, 100);
        assert_eq!((gaps.free, gaps.found), (301, vec![(100, 300)]));
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// All samples of every width, and all amplitudes from 0 on: comparing the
    /// integers decides as the comparison of the amplitudes in §2.2.
    #[kani::proof]
    fn a_sample_is_silent_if_its_amplitude_is() {
        let (x, amplitude): (i32, f64) = (kani::any(), kani::any());
        kani::assume(amplitude >= 0.0);
        let bits: u16 = kani::any();
        kani::assume(matches!(bits, 8 | 16 | 24 | 32));
        let scale = (1u64 << (bits - 1)) as f64;
        assert_eq!(x.unsigned_abs() <= largest_silent(amplitude, scale), (x as f64 / scale).abs() <= amplitude);
    }
}
