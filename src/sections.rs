//! Where a sound is divided so that several agents can work on it, and where it
//! has sound at all. The rules are those of the share specification, §3.

use crate::math::from_decibels;
use std::ops::Range;

/// So many blocks make a pause in which two sections can meet.
const PAUSE: usize = 8;
/// Sound with fewer quiet blocks in between is one span.
const GAP: usize = 10;
/// A place moves by at most so many seconds.
const FARTHEST: u64 = 30;
/// Sound without subtitles is reported from so many seconds on.
const MISSED: u64 = 1;

/// The levels of a sound, block by block.
pub struct Levels {
    rate: u64,
    channels: usize,
    /// The frames of a block: 50 ms.
    block: u64,
    /// The sums of the squares of all samples in front of each block, and in all.
    sums: Vec<u64>,
    /// Those of the block that has begun, and its frames.
    open: (u64, u64),
}

impl Levels {
    pub fn new(rate: u32, channels: usize) -> Levels {
        Levels { rate: rate as u64, channels, block: (rate as u64 / 20).max(1), sums: vec![0], open: (0, 0) }
    }

    /// Take the next frames. Their samples are interleaved.
    pub fn push(&mut self, mut samples: &[i16]) {
        while !samples.is_empty() {
            let frames = (samples.len() / self.channels).min((self.block - self.open.1) as usize);
            let (now, rest) = samples.split_at(frames * self.channels);
            // Rows of samples, whose sums stay within 32 bits each.
            self.open.0 += now.iter().map(|&x| (x as i32 * x as i32) as u64).sum::<u64>();
            self.open.1 += frames as u64;
            samples = rest;
            if self.open.1 == self.block {
                self.end_block();
            }
        }
    }

    fn end_block(&mut self) {
        self.sums.push(self.sums[self.sums.len() - 1] + self.open.0);
        self.open = (0, 0);
    }

    /// The whole sound has been taken. `threshold` is in decibels below full scale.
    pub fn finish(mut self, threshold: Option<f64>) -> Measured {
        let frames = (self.sums.len() as u64 - 1) * self.block + self.open.1;
        if self.open.1 > 0 {
            self.end_block();
        }
        let samples = (frames * self.channels as u64).max(1) as f64;
        let mean = self.sums[self.sums.len() - 1] as f64 / samples;
        let square = |decibels: f64| from_decibels(decibels) * from_decibels(decibels);
        const FULL: f64 = 32768.0 * 32768.0;
        let limit = threshold.map_or((mean * square(-25.0)).max(FULL * square(-60.0)), |threshold| FULL * square(threshold));
        Measured { levels: self, frames, limit }
    }
}

/// The levels of a whole sound.
pub struct Measured {
    levels: Levels,
    pub frames: u64,
    /// The mean of the squares above which a block has sound.
    limit: f64,
}

/// A part of the sound.
#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub frames: Range<u64>,
    /// Whether it begins in the middle of sound, because there was no pause.
    pub in_sound: bool,
}

impl Measured {
    /// The threshold in decibels below full scale.
    pub fn threshold(&self) -> f64 {
        10.0 * crate::math::log10(self.limit / (32768.0 * 32768.0))
    }

    fn has_sound(&self, blocks: Range<usize>) -> bool {
        let Levels { ref sums, block, channels, .. } = self.levels;
        let frames = (blocks.end as u64 * block).min(self.frames) - blocks.start as u64 * block;
        (sums[blocks.end] - sums[blocks.start]) as f64 > self.limit * (frames * channels as u64) as f64
    }

    /// Divide the sound into sections of about so many seconds. They cover it
    /// without a gap, and none of them is empty unless the sound is.
    pub fn divide(&self, seconds: f64) -> Vec<Section> {
        let Levels { ref sums, block, rate, .. } = self.levels;
        let count = (self.frames as f64 / (rate as f64 * seconds)).round().clamp(1.0, self.frames.max(1) as f64) as u64;
        let far = (self.frames / count / 4).min(FARTHEST * rate);
        let mut sections = Vec::new();
        let (mut start, mut in_sound) = (0, false);
        for number in 1..count {
            let target = (self.frames as u128 * number as u128 / count as u128) as u64;
            // The middle of a run of blocks is between two of them.
            let middle = |first: usize| (first + PAUSE / 2) as u64 * block;
            let nearest = |frames: u64| ((frames / block) as usize).saturating_sub(PAUSE / 2);
            let last = nearest(target + far).min(sums.len().saturating_sub(PAUSE + 1));
            let runs = (nearest(target - far)..=last).filter(|&first| middle(first).abs_diff(target) <= far && first + PAUSE < sums.len());
            let quietest = runs.min_by_key(|&first| (sums[first + PAUSE] - sums[first], middle(first).abs_diff(target)));
            let (end, next) = match quietest {
                Some(first) if !self.has_sound(first..first + PAUSE) => (self.middle_of_pause(first, target - far..target + far), false),
                Some(first) => (middle(first), true),
                None => (target, true),
            };
            if end > start && end < self.frames {
                sections.push(Section { frames: start..end, in_sound });
                (start, in_sound) = (end, next);
            }
        }
        sections.push(Section { frames: start..self.frames, in_sound });
        sections
    }

    /// The middle of the pause that has these blocks, as far as it lies in `within`.
    fn middle_of_pause(&self, first: usize, within: Range<u64>) -> u64 {
        let block = self.levels.block;
        let is_quiet = |number: &usize| !self.has_sound(*number..number + 1);
        let start = (0..first).rev().take_while(|number| *number as u64 * block >= within.start).take_while(is_quiet).last();
        let end = (first + PAUSE..self.levels.sums.len() - 1).take_while(|number| (*number as u64 + 1) * block <= within.end).take_while(is_quiet).last();
        (start.unwrap_or(first) as u64 + end.map_or(first + PAUSE, |last| last + 1) as u64) * block / 2
    }

    /// Where there is sound, with only short pauses.
    pub fn spans(&self) -> Vec<Range<u64>> {
        let block = self.levels.block;
        let mut spans: Vec<Range<u64>> = Vec::new();
        for number in (0..self.levels.sums.len() - 1).filter(|&number| self.has_sound(number..number + 1)) {
            let (start, end) = (number as u64 * block, ((number as u64 + 1) * block).min(self.frames));
            match spans.last_mut() {
                Some(last) if start - last.end < GAP as u64 * block => last.end = end,
                _ => spans.push(start..end),
            }
        }
        spans
    }
}

/// The parts of `spans` for which there is no subtitle, if they are long. `shown` are
/// the times of the subtitles in the order in which they begin. All of them count in
/// the same unit, of which a second has `rate`.
pub fn missed(spans: &[Range<u64>], shown: &[Range<u64>], rate: u64) -> Vec<Range<u64>> {
    let mut missed = Vec::new();
    for span in spans {
        let mut from = span.start;
        let within = shown.iter().filter(|shown| shown.end > span.start && shown.start < span.end);
        for next in within.cloned().chain([span.end..span.end]) {
            if next.start >= from + MISSED * rate {
                missed.push(from..next.start);
            }
            from = from.max(next.end);
        }
    }
    missed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_files::Random;

    /// Seconds of noise (true) and near silence (false) in two channels.
    fn measured(rate: u32, parts: &[(f64, bool)], threshold: Option<f64>) -> Measured {
        let mut random = Random(5);
        let mut levels = Levels::new(rate, 2);
        for &(seconds, is_loud) in parts {
            let size = if is_loud { 6000 } else { 4 };
            let samples: Vec<i16> = (0..2 * (seconds * rate as f64) as usize).map(|_| random.below(size) as i16 - size as i16 / 2).collect();
            // In parts of any length.
            samples.chunks(2 * 777).for_each(|part| levels.push(part));
        }
        levels.finish(threshold)
    }

    #[test]
    fn sections_meet_in_pauses() {
        // Speech with a pause of 0.6 s, 3 s behind the middle, and a shorter one nearer to it.
        let measured = measured(8000, &[(41.0, true), (0.2, false), (1.8, true), (0.6, false), (36.4, true)], None);
        let sections = measured.divide(40.0);
        assert_eq!(sections.len(), 2);
        let at = sections[0].frames.end as f64 / 8000.0;
        assert!((43.25..=43.35).contains(&at) && !sections[1].in_sound, "{at}");
        assert_eq!(sections[1].frames, sections[0].frames.end..80 * 8000);
        assert_eq!(measured.divide(1000.0), [Section { frames: 0..80 * 8000, in_sound: false }]);
        // Every quarter of the sound but the one with the pauses has none.
        let quarters = measured.divide(20.0);
        assert_eq!(quarters.iter().map(|section| section.in_sound).collect::<Vec<_>>(), [false, true, false, true]);

        let spans: Vec<_> = measured.spans().iter().map(|span| [span.start, span.end].map(|at| (at as f64 / 800.0).round() / 10.0)).collect();
        assert_eq!(spans, [[0.0, 43.0], [43.6, 80.0]]);
    }

    /// Any sound is covered without a gap, in sections that are neither empty nor much
    /// longer than they should be.
    #[test]
    fn sections_cover_everything() {
        let mut random = Random(11);
        for round in 0..300 {
            let rate = random.one_of(&[8000, 11025, 16000]);
            let parts: Vec<_> = (0..1 + random.below(9)).map(|_| (random.below(40) as f64 / 7.0, random.below(3) > 0)).collect();
            let measured = measured(rate as u32, &parts, random.one_of(&[None, Some(-50.0)]));
            let seconds = random.one_of(&[1.0, 2.5, 7.0, 60.0]);
            let sections = measured.divide(seconds);
            assert_eq!((sections[0].frames.start, sections[sections.len() - 1].frames.end), (0, measured.frames), "round {round}");
            assert!(sections.windows(2).all(|two| two[0].frames.end == two[1].frames.start), "round {round}");
            let most = (seconds * 2.3 * rate as f64) as u64;
            assert!(sections.len() == 1 || sections.iter().all(|s| (1..most).contains(&(s.frames.end - s.frames.start))), "round {round}: {sections:?}");
            let wanted = measured.frames as f64 / rate as f64 / seconds;
            assert!((sections.len() as f64 - wanted).abs() <= 0.5 || wanted < 0.5, "round {round}: {} instead of {wanted}", sections.len());
            // Spans are apart from each other, and lie within the sound.
            let spans = measured.spans();
            assert!(spans.windows(2).all(|two| two[0].end + measured.levels.block * GAP as u64 <= two[1].start), "round {round}: {spans:?}");
            assert!(spans.iter().all(|span| span.start < span.end && span.end <= measured.frames), "round {round}: {spans:?}");
        }
        assert_eq!(measured(8000, &[], None).divide(5.0), [Section { frames: 0..0, in_sound: false }]);
    }

    #[test]
    fn long_sound_without_subtitles_is_reported() {
        let spans = [0..10_000, 20_000..20_999, 30_000..40_000];
        assert_eq!(missed(&spans, &[], 1000), [0..10_000, 30_000..40_000]);
        let shown = [999..5_000, 3_500..4_000, 6_000..31_000, 32_000..39_001];
        assert_eq!(missed(&spans, &shown, 1000), [5_000..6_000, 31_000..32_000]);
        assert_eq!(missed(&spans, &[0..50_000], 1000), []);
    }

    /// The threshold is 25 dB below the mean, or what the caller states.
    #[test]
    fn what_counts_as_sound() {
        let square = |size: i16, threshold| {
            let mut levels = Levels::new(8000, 1);
            levels.push(&vec![size; 8000]);
            levels.push(&vec![0; 800]);
            levels.finish(threshold)
        };
        let mean = 20.0 * (3000.0f64 / 32768.0).log10() + 10.0 * (8000.0f64 / 8800.0).log10();
        assert!((square(3000, None).threshold() - (mean - 25.0)).abs() < 1e-9);
        assert!((square(30, None).threshold() - -60.0).abs() < 1e-9);
        assert_eq!(square(30, None).spans(), []);
        assert_eq!(square(30, Some(-61.0)).spans(), [0..8000]);
        assert_eq!(square(0, None).divide(0.5).len(), 2);
        // The last block is only as long as the sound.
        let mut levels = Levels::new(8000, 1);
        levels.push(&[&vec![0; 8000][..], &[100; 10]].concat());
        assert_eq!(levels.finish(Some(-51.0)).spans(), [8000..8010]);
    }
}
