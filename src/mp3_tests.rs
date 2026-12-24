use super::*;
use crate::bits::tests::{is_complete, pack};

type Bits = Vec<(u32, u32)>;

/// A channel of a granule, as it is written.
#[derive(Clone)]
pub struct Draft {
    lines: Vec<i32>,
    /// The lines from here on are written in groups of four.
    big: usize,
    gain: u32,
    sizes: u32,
    /// The scale factors and their sizes.
    factors: Bits,
    block: usize,
    is_mixed: bool,
    codes: [usize; 3],
    regions: [u32; 2],
    attenuation: [u32; 3],
    emphasis: u32,
    scale: u32,
    groups: usize,
    /// Bits behind the values.
    filling: Bits,
}

/// Values up to 8206, all with the same code.
pub fn draft(lines: &[i32]) -> Draft {
    Draft {
        lines: lines.to_vec(),
        big: lines.len().next_multiple_of(2),
        gain: 170,
        sizes: 0,
        factors: Vec::new(),
        block: 0,
        is_mixed: false,
        codes: [31; 3],
        regions: [7, 3],
        attenuation: [0; 3],
        emphasis: 0,
        scale: 0,
        groups: 0,
        filling: Vec::new(),
    }
}

impl Draft {
    /// Where the codes change.
    fn ends(&self, rate: usize) -> [usize; 2] {
        let long = |count: u32| LONG_BANDS[rate][..count.min(22) as usize].iter().sum();
        match self.block {
            0 => [long(self.regions[0] + 1), long(self.regions[0] + self.regions[1] + 2)],
            SHORT => [9 * SHORT_BANDS[rate][0], LINES],
            _ => [long(8), LINES],
        }
    }

    fn pair(&self, code: usize, pair: &[i32]) -> Bits {
        // The codes that do not exist are written like the last one.
        let ((base, codes), more) = CODES[code].or(CODES[31]).unwrap();
        let value = |i: usize| pair.get(i).map_or(0, |value| value.unsigned_abs());
        let limited = |i: usize| (value(i) as usize).min(if more > 0 { 15 } else { LINES });
        let (bits, length) = codes[limited(0) * base + limited(1)];
        let mut out = vec![(bits, length as u32)];
        for i in 0..2 {
            out.extend((limited(i) == 15).then(|| (value(i) - 15, more)));
            out.extend((value(i) > 0).then(|| ((pair[i] < 0) as u32, 1)));
        }
        out
    }

    fn main(&self, rate: usize) -> Bits {
        let mut out = self.factors.clone();
        let (big, small) = self.lines.split_at(self.big.min(self.lines.len()));
        for (i, pair) in big.chunks(2).enumerate() {
            let region = self.ends(rate).iter().filter(|end| 2 * i >= **end).count();
            out.extend(self.pair(self.codes[region], pair));
        }
        for group in small.chunks(4) {
            let symbol = (0..4).fold(0, |symbol, i| symbol << 1 | group.get(i).is_some_and(|value| *value != 0) as usize);
            let (bits, length) = GROUPS[self.groups][symbol];
            out.push((bits, length as u32));
            out.extend(group.iter().filter(|value| **value != 0).map(|value| ((*value < 0) as u32, 1)));
        }
        out.extend(&self.filling);
        out
    }

    fn side(&self, rate: usize) -> Bits {
        let length = self.main(rate).iter().map(|bits| bits.1).sum();
        let mut out = vec![(length, 12), (self.big as u32 / 2, 9), (self.gain, 8), (self.sizes, if rate < 3 { 4 } else { 9 })];
        let codes = self.codes.map(|code| (code as u32, 5));
        out.push(((self.block > 0) as u32, 1));
        if self.block > 0 {
            out.extend([(self.block as u32, 2), (self.is_mixed as u32, 1), codes[0], codes[1]]);
            out.extend(self.attenuation.map(|steps| (steps, 3)));
        } else {
            out.extend(codes);
            out.extend([(self.regions[0], 4), (self.regions[1], 3)]);
        }
        out.extend((rate < 3).then_some((self.emphasis, 1)));
        out.extend([(self.scale, 1), (self.groups as u32, 1)]);
        out
    }
}

const STEREO: u8 = 0;
const JOINT: u8 = 0x40;
const INTENSITY: u8 = 0x50;
const MS: u8 = 0x60;
const MONO: u8 = 0xC0;

/// The frames of a stream with the largest bit rate.
#[derive(Clone, Copy)]
pub struct Kind {
    pub rate: usize,
    pub mode: u8,
    pub has_checksum: bool,
}

pub const MONO_44: Kind = Kind { rate: 0, mode: MONO, has_checksum: false };

impl Kind {
    fn channels(&self) -> usize {
        1 + (self.mode != MONO) as usize
    }

    fn granules(&self) -> usize {
        1 + (self.rate < 3) as usize
    }

    /// Header and side information, and the main data. It begins `begin` bytes
    /// in front of the frame.
    fn parts(&self, granules: &[Vec<Draft>], shared: [u32; 2], begin: u32) -> (Vec<u8>, Vec<u8>) {
        assert_eq!(granules.len(), self.granules());
        let version = [3, 2, 0][self.rate / 3];
        let second = 0xE2 | version << 3 | !self.has_checksum as u8;
        let header = vec![0xFF, second, 0xE0 | (self.rate as u8 % 3) << 2, self.mode];
        let mut side: Bits = match (self.rate < 3, self.channels()) {
            (true, 1) => vec![(begin, 9), (0, 5), (shared[0], 4)],
            (true, _) => vec![(begin, 9), (0, 3), (shared[0], 4), (shared[1], 4)],
            (false, channels) => vec![(begin, 8), (0, channels as u32)],
        };
        let drafts = || granules.iter().inspect(|channels| assert_eq!(channels.len(), self.channels())).flatten();
        side.extend(drafts().flat_map(|draft| draft.side(self.rate)));
        let main: Bits = drafts().flat_map(|draft| draft.main(self.rate)).collect();
        let checksum = if self.has_checksum { vec![0xFF, 0xFB] } else { Vec::new() };
        ([header, checksum, pack(&side)].concat(), pack(&main))
    }

    /// A frame that holds all of its main data.
    pub fn frame(&self, granules: &[Vec<Draft>]) -> Vec<u8> {
        self.sharing(granules, [0; 2])
    }

    fn sharing(&self, granules: &[Vec<Draft>], shared: [u32; 2]) -> Vec<u8> {
        let (head, main) = self.parts(granules, shared, 0);
        fill([head, main].concat())
    }

    /// The sound of these granules, and what still follows from them.
    fn sound(&self, granules: &[Vec<Draft>]) -> Vec<Vec<f32>> {
        let mut granules = granules.to_vec();
        let silent = vec![draft(&[]); self.channels()];
        granules.resize((granules.len() + 1).next_multiple_of(self.granules()), silent);
        let frames: Vec<_> = granules.chunks(self.granules()).map(|granules| self.frame(granules)).collect();
        decode(&frames).unwrap()
    }
}

/// Zeros up to the length that the header states.
fn fill(mut frame: Vec<u8>) -> Vec<u8> {
    let length = Header::read(&frame).unwrap().length as usize;
    assert!(frame.len() <= length, "{} bytes in a frame of {length}", frame.len());
    frame.resize(length, 0);
    frame
}

/// A decoder that gets the frames as they lie in the file.
#[derive(Default)]
pub struct All(Reservoir, Decoder);

impl All {
    /// Returns whether the data of the frame is complete.
    pub fn decode(&mut self, frame: &[u8], out: &mut [Vec<f32>]) -> R<bool> {
        let unit = self.0.next(frame)?;
        self.1.decode(&unit, out)?;
        Ok(unit.is_complete())
    }
}

fn decode(frames: &[Vec<u8>]) -> R<Vec<Vec<f32>>> {
    let mut decoder = All::default();
    let mut out = vec![Vec::new(); Frame::read(&frames[0])?.channels];
    for frame in frames {
        assert!(decoder.decode(frame, &mut out)?);
    }
    Ok(out)
}

fn error_of(frame: Vec<u8>) -> String {
    decode(&[frame]).err().map(|error| error.code).unwrap_or_default()
}

/// Some values on `count` lines from `start` on.
fn values(start: usize, count: usize) -> Vec<i32> {
    let value = |i: usize| (i as i32 * 7 % 11 - 5) * 3 + 1;
    (0..start).map(|_| 0).chain((0..count).map(value)).collect()
}

fn scaled_by(factor: f32, sound: &[Vec<f32>]) -> Vec<Vec<f32>> {
    sound.iter().map(|samples| samples.iter().map(|sample| sample * factor).collect()).collect()
}

fn largest(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0, |largest, sample| sample.abs().max(largest))
}

/// The kinds of blocks: long, short and mixed ones.
const KINDS: [(usize, bool); 3] = [(0, false), (SHORT, false), (SHORT, true)];

/// The lines of the bands as they are written, with the window in short ones.
fn places(rate: usize, (block, is_mixed): (usize, bool)) -> Vec<(Range<usize>, Option<usize>)> {
    let long = match (block, is_mixed) {
        (SHORT, false) => 0,
        (SHORT, true) => if rate < 3 { 8 } else { 6 },
        _ => 22,
    };
    let mut start = 0;
    let mut place = |width: usize, window| {
        start += width;
        (start - width..start, window)
    };
    let mut places: Vec<_> = LONG_BANDS[rate][..long].iter().map(|&width| place(width, None)).collect();
    if block == SHORT {
        let short = SHORT_BANDS[rate][if is_mixed { 3 } else { 0 }..].iter();
        places.extend(short.flat_map(|&width| [(width, 0), (width, 1), (width, 2)]).map(|(width, window)| place(width, Some(window))));
    }
    places
}

#[test]
fn every_code_is_complete() {
    for (number, code) in CODES.iter().enumerate().skip(1) {
        let Some(((base, codes), _)) = code else {
            assert!([4, 14].contains(&number));
            continue;
        };
        assert!(codes.len() == base * base && is_complete(codes), "code {number}");
    }
    assert!(GROUPS.iter().all(|codes| is_complete(codes)));
    for rate in 0..9 {
        for kind in KINDS {
            assert_eq!(places(rate, kind).last().map(|place| place.0.end), Some(LINES));
        }
    }
}

#[test]
fn each_region_has_its_code() {
    for rate in [0, 4, 8] {
        let kind = Kind { rate, ..MONO_44 };
        for (block, is_mixed) in [(0, false), (1, false), (SHORT, false), (SHORT, true), (3, true)] {
            if is_mixed && rate == 8 && block == SHORT {
                continue;
            }
            let lines: Vec<i32> = (0..200).map(|i| (i % 3 - 1) * (i % 2)).collect();
            let plain = Draft { block, is_mixed, ..draft(&lines) };
            let expected = kind.sound(&[vec![plain.clone()]]);
            assert!(largest(&expected[0]) > 0.0);
            for codes in [[1, 5, 13], [9, 2, 24], [16, 12, 1], [7, 30, 6]] {
                for regions in [[0, 0], [5, 7], [15, 7]] {
                    assert_eq!(kind.sound(&[vec![Draft { codes, regions, ..plain.clone() }]]), expected, "{rate} {block} {codes:?}");
                }
            }
            // The rest in groups of four.
            for groups in [0, 1] {
                let grouped = Draft { big: 20, groups, codes: [10; 3], ..plain.clone() };
                assert_eq!(kind.sound(&[vec![grouped]]), expected);
            }
        }
    }
    // Values from 15 on have more bits. The power of 4/3 is applied to all of them.
    for (value, code) in [(15, 13), (15, 16), (16, 16), (18, 17), (30, 24), (8206, 23)] {
        let sound = MONO_44.sound(&[vec![Draft { codes: [code; 3], ..draft(&[value]) }]]);
        let one = MONO_44.sound(&[vec![draft(&[1])]]);
        let factor = largest(&sound[0]) as f64 / largest(&one[0]) as f64;
        assert!((factor / (value as f64).powf(4.0 / 3.0) - 1.0).abs() < 1e-6, "{value}: {factor}");
    }
}

#[test]
fn gain_and_scale_factors() {
    let sound = |rate: usize, draft: Draft| Kind { rate, ..MONO_44 }.sound(&[vec![draft]]);
    let lines = values(0, 300);
    assert_eq!(sound(0, Draft { gain: 174, ..draft(&lines) }), scaled_by(2.0, &sound(0, draft(&lines))));
    for rate in [1, 3] {
        for (block, is_mixed) in KINDS {
            let places = places(rate, (block, is_mixed));
            let top = places.len() - if block == SHORT { 3 } else { 1 };
            // Every band has another factor. The sizes are 4 and 3 bits, or 4, 4,
            // 3 and 2.
            let sizes = match (rate < 3, block, is_mixed) {
                (true, 0, _) => vec![(11, 4), (10, 3)],
                (true, _, false) => vec![(18, 4), (18, 3)],
                (true, _, true) => vec![(17, 4), (18, 3)],
                (false, 0, _) => vec![(6, 4), (5, 4), (5, 3), (5, 2)],
                (false, _, false) => vec![(9, 4), (9, 4), (9, 3), (9, 2)],
                (false, _, true) => vec![(6, 4), (9, 4), (9, 3), (9, 2)],
            };
            let factors: Bits = sizes.iter().flat_map(|&(count, size)| vec![size; count]).enumerate().map(|(i, size)| ((i * 5 + 1) as u32 % (1 << size), size)).collect();
            assert_eq!(factors.len(), top, "{rate} {block} {is_mixed}");
            for (band, (place, window)) in places.iter().enumerate() {
                let factor = factors.get(band).map_or(0, |factor| factor.0);
                let coded = Draft {
                    factors: factors.clone(),
                    sizes: if rate < 3 { 15 } else { (4 * 5 + 4) << 4 | 3 << 2 | 2 },
                    attenuation: [1, 2, 3],
                    block,
                    is_mixed,
                    ..draft(&values(place.start, place.len()))
                };
                let steps = window.map_or(0, |window| 8 * (window as u32 + 1));
                for scale in [0, 1] {
                    let plain = Draft { gain: coded.gain - steps - (factor << (1 + scale)), factors: Vec::new(), sizes: 0, attenuation: [0; 3], ..coded.clone() };
                    assert_eq!(sound(rate, Draft { scale, ..coded.clone() }), sound(rate, plain), "{rate} {block} {is_mixed} {band}");
                }
            }
        }
    }
}

#[test]
fn emphasis_and_other_divisions_of_the_factors() {
    let emphasis = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 3, 2];
    let lines = values(0, 400);
    let written = Draft { sizes: 9, factors: emphasis.map(|factor| (factor, 2)).to_vec(), ..draft(&lines) };
    assert_eq!(MONO_44.sound(&[vec![Draft { emphasis: 1, ..draft(&lines) }]]), MONO_44.sound(&[vec![written]]));
    // MPEG-2 has it with the sizes from 500 on.
    let kind = Kind { rate: 4, ..MONO_44 };
    let ways = [(400 + ((2 * 5 + 3) << 2 | 1), [(6, 2), (5, 3), (7, 1), (3, 0)], 0), (500 + 2 * 3 + 1, [(11, 2), (10, 1), (0, 0), (0, 0)], 1)];
    for (sizes, groups, is_emphasized) in ways {
        let widths = groups.iter().flat_map(|&(count, size)| vec![size; count]);
        let factors: Bits = widths.enumerate().map(|(i, size)| ((i as u32 * 5 + 1) % (1 << size), size)).collect();
        let sum = |i: usize| factors[i].0 + is_emphasized * emphasis[i];
        let written = Draft {
            sizes: (4 * 5 + 4) << 4 | 3 << 2 | 3,
            factors: (0..21).map(|i| (sum(i), if i < 11 { 4 } else { 3 })).collect(),
            ..draft(&lines)
        };
        assert_eq!(kind.sound(&[vec![Draft { sizes, factors, ..draft(&lines) }]]), kind.sound(&[vec![written]]), "{sizes}");
    }
}

#[test]
fn the_second_granule_shares_factors() {
    let factors = |from: u32| (0..21).map(|i| ((i * 3 + from) % 4, 2)).collect::<Bits>();
    let with = |factors: Bits| Draft { sizes: 9, factors, ..draft(&values(0, 400)) };
    for shared in 0..16 {
        let is_shared = |band: usize| shared >> (3 - [6, 11, 16].iter().filter(|start| band >= **start).count()) & 1 == 1;
        let (first, second) = (factors(0), factors(1));
        let mixed = (0..21).map(|band| if is_shared(band) { first[band] } else { second[band] }).collect();
        let rest = (0..21).filter(|band| !is_shared(*band)).map(|band| second[band]).collect();
        let coded = MONO_44.sharing(&[vec![with(first.clone())], vec![with(rest)]], [shared, 0]);
        let written = MONO_44.frame(&[vec![with(first.clone())], vec![with(mixed)]]);
        assert_eq!(decode(&[coded]).unwrap(), decode(&[written]).unwrap(), "{shared}");
    }
    // A short block has none that a long one could use.
    let short = |shared| MONO_44.sharing(&[vec![Draft { block: SHORT, ..draft(&[1]) }], vec![draft(&[1])]], [shared, 0]);
    assert_eq!((error_of(short(0)).as_str(), error_of(short(4)).as_str()), ("", "invalid_bitstream"));
}

/// Whether both sound the same, but for rounding.
fn is_close(a: &[f32], b: &[f32]) -> bool {
    let differences: Vec<f32> = a.iter().zip(b).map(|(a, b)| a - b).collect();
    a.len() == b.len() && largest(&differences) <= 1e-6 * largest(a).max(largest(b))
}

#[test]
fn mid_and_side() {
    let kind = |mode| Kind { mode, ..MONO_44 };
    let lines = values(0, 200);
    let negative: Vec<i32> = lines.iter().map(|value| -value).collect();
    for (block, is_mixed) in KINDS {
        let with = |lines: &[i32], gain| Draft { block, is_mixed, gain, ..draft(lines) };
        let half = [with(&lines, 168), with(&negative, 168)];
        let none = with(&[], 170);
        for (mid, side, left, right) in [
            (with(&lines, 170), none.clone(), half[0].clone(), half[0].clone()),
            (none.clone(), with(&lines, 170), half[0].clone(), half[1].clone()),
            (with(&lines, 170), with(&lines, 170), with(&lines, 172), none.clone()),
        ] {
            let coded = kind(MS).sound(&[vec![mid.clone(), side.clone()]]);
            let plain = kind(STEREO).sound(&[vec![left, right]]);
            assert!((0..2).all(|channel| is_close(&coded[channel], &plain[channel])));
            // Joint stereo without M/S is plain stereo.
            let granules = [vec![mid, side]];
            assert_eq!(kind(JOINT).sound(&granules), kind(STEREO).sound(&granules));
        }
    }
}

/// How loud the two channels are, compared with those of plain stereo in which
/// both have the lines of the left one.
fn levels(kind: Kind, left: &Draft, right: Draft) -> [f32; 2] {
    let plain = Kind { mode: STEREO, ..kind }.sound(&[vec![left.clone(); 2]]);
    let coded = kind.sound(&[vec![left.clone(), right]]);
    let level = |channel: usize| {
        let level = largest(&coded[channel]) / largest(&plain[0]);
        assert!(is_close(&coded[channel], &scaled_by(level, &plain[..1])[0]));
        level
    };
    [level(0), level(1)]
}

fn assert_levels(levels: [f32; 2], expected: [f64; 2], case: &str) {
    assert!((0..2).all(|i| (levels[i] as f64 - expected[i]).abs() < 1e-5), "{case}: {levels:?}, not {expected:?}");
}

#[test]
fn positions_of_intensity_stereo() {
    const HALF: f64 = std::f64::consts::FRAC_1_SQRT_2;
    for (block, is_mixed) in KINDS {
        let left = Draft { block, is_mixed, ..draft(&values(0, 300)) };
        let count = places(0, (block, is_mixed)).len() - if block == SHORT { 3 } else { 1 };
        for position in 0..8 {
            // The ratio of the channels is a tangent. 7 is no position.
            let ratio = (position as f64 * std::f64::consts::PI / 12.0).tan();
            let at = if position == 7 { [1.0, 0.0] } else { [ratio / (1.0 + ratio), 1.0 / (1.0 + ratio)] };
            let right = Draft { block, is_mixed, sizes: 13, factors: vec![(position, 3); count], ..draft(&[]) };
            let case = format!("{block} {is_mixed} {position}");
            assert_levels(levels(Kind { mode: INTENSITY, ..MONO_44 }, &left, right.clone()), at, &case);
            let both = if position == 7 { [HALF; 2] } else { at };
            assert_levels(levels(Kind { mode: INTENSITY | MS, ..MONO_44 }, &left, right), both, &case);
        }
    }
    // MPEG-2: every second position attenuates the other channel. The last bit of
    // the sizes says how far. The largest value of a size is no position.
    for coarse in 0..2 {
        let step = |position: u32| 2f64.powf(-(position.div_ceil(2) as f64) * (1.0 + coarse as f64) / 4.0);
        let at = |position: u32| if position % 2 == 1 { [step(position), 1.0] } else { [1.0, step(position)] };
        let ways = [
            (36 * 4 + 6 * 3 + 2, [(7, 4), (7, 3), (7, 2), (0, 0)]),
            (180 + 16 * 3 + 4 * 2 + 1, [(6, 3), (6, 2), (6, 1), (3, 0)]),
            (244 + 3 * 3 + 2, [(8, 3), (8, 2), (5, 0), (0, 0)]),
        ];
        for (sizes, groups) in ways {
            let mut band = 0;
            for (group, (count, size)) in groups.into_iter().enumerate().filter(|(_, (count, _))| *count > 0) {
                let places = places(4, (0, false));
                let lines = values(places[band].0.start, places[band].0.len());
                for position in 0..1 << size {
                    let factors = groups.iter().enumerate().flat_map(|(i, &(n, width))| vec![(if i == group { position } else { 0 }, width); n]);
                    let right = Draft { sizes: 2 * sizes + coarse, factors: factors.collect(), ..draft(&[]) };
                    let is_none = size > 0 && position == (1 << size) - 1;
                    let expected = if is_none { [1.0, 0.0] } else { at(position) };
                    let kind = Kind { rate: 4, mode: INTENSITY, has_checksum: false };
                    assert_levels(levels(kind, &draft(&lines), right), expected, &format!("{sizes} {group} {position}"));
                }
                band += count;
            }
        }
    }
}

#[test]
fn bands_of_intensity_stereo() {
    // All positions say: only the right channel.
    for (block, is_mixed) in KINDS {
        let places = places(0, (block, is_mixed));
        let top = places.len() - if block == SHORT { 3 } else { 1 };
        let with = |lines: &[i32]| Draft { block, is_mixed, ..draft(lines) };
        for coded in [1, 5, 9, 16] {
            // A value in the right channel, small enough not to matter here.
            let mut right = vec![0; places[coded].0.start];
            right.push(1);
            let right = Draft { sizes: 13, factors: vec![(0, 3); top], gain: 60, ..with(&right) };
            for (band, (place, window)) in places.iter().enumerate() {
                let kind = Kind { mode: INTENSITY, ..MONO_44 };
                let sound = kind.sound(&[vec![with(&values(place.start, place.len())), right.clone()]]);
                // A band is moved if the right channel has no values in it and
                // above it, in the same window.
                let is_same = places[coded].1.is_none() || window.is_none() || *window == places[coded].1;
                let is_moved = band > coded && !(is_same && band <= coded) && !(window.is_none() && places[coded].1.is_some());
                let is_moved = is_moved || (band < coded && !is_same);
                let [left, right] = [largest(&sound[0]), largest(&sound[1])];
                assert_eq!(left < right, is_moved, "{block} {is_mixed} {coded} {band}: {left} {right}");
            }
        }
        // The highest band has the position of the one below it.
        let (place, window) = places.last().unwrap();
        let factors = (0..top).map(|band| (if band == top - 1 { 6 } else { 0 }, 3)).collect();
        let right = Draft { sizes: 13, factors, ..with(&[]) };
        let kind = Kind { mode: INTENSITY, ..MONO_44 };
        assert!(window.is_none() || *window == Some(2));
        assert_levels(levels(kind, &with(&values(place.start, 50)), right), [1.0, 0.0], "highest band");
    }
}

#[test]
fn emphasis_is_not_for_positions() {
    // The sizes from 488 on have another meaning in the right channel.
    let kind = Kind { rate: 4, mode: INTENSITY, has_checksum: false };
    let lines = values(LONG_BANDS[4][..12].iter().sum(), 20);
    let coded = kind.sound(&[vec![draft(&[]), Draft { sizes: 488, ..draft(&lines) }]]);
    let plain = Kind { mode: STEREO, ..kind }.sound(&[vec![draft(&[]), draft(&lines)]]);
    assert_eq!(coded, plain);
}

#[test]
fn main_data_in_the_frames_before() {
    let granules = |from: usize| [vec![draft(&values(from, 250))], vec![draft(&values(from + 3, 200))]];
    let (one, two, three) = (granules(0), granules(20), granules(40));
    let expected = decode(&[MONO_44.frame(&one), MONO_44.frame(&two), MONO_44.frame(&three)]).unwrap();
    for begin in [1, 100, 300] {
        // The main data of the second and the third frame begins in the one before.
        let mut frames = vec![MONO_44.frame(&one)];
        for granules in [&two, &three] {
            let (head, main) = MONO_44.parts(granules, [0; 2], begin);
            let (before, rest) = main.split_at(begin as usize);
            let last = frames.last_mut().unwrap();
            let start = last.len() - before.len();
            last[start..].copy_from_slice(before);
            frames.push(fill([&head, rest].concat()));
        }
        assert_eq!(decode(&frames).unwrap(), expected);

        // Without the first frame, the second one is silent, but the third is not.
        let (mut decoder, mut out) = (All::default(), vec![Vec::new()]);
        let complete: Vec<bool> = frames[1..].iter().map(|frame| decoder.decode(frame, &mut out).unwrap()).collect();
        assert_eq!((complete, largest(&out[0][..1152])), (vec![false, true], 0.0));
        let (alone, silent) = (decode(&[MONO_44.frame(&three)]).unwrap(), &out[0][1152..]);
        assert_eq!(silent, &alone[0][..]);
    }
    // What the frame before has used itself is not the beginning of another one.
    // A frame of this kind has room for 467 bytes.
    let kind = Kind { rate: 4, ..MONO_44 };
    let filled = |bytes: usize| [vec![Draft { filling: vec![(0, 8); bytes], ..draft(&[]) }]];
    let frame = |bytes: usize, begin: u32| {
        let (head, main) = kind.parts(&filled(bytes), [0; 2], begin);
        fill([&head, &main[begin as usize..]].concat())
    };
    let are_complete = |frames: &[Vec<u8>]| {
        let (mut decoder, mut out) = (All::default(), vec![Vec::new()]);
        frames.iter().map(|frame| decoder.decode(frame, &mut out).unwrap()).collect::<Vec<bool>>()
    };
    assert_eq!(are_complete(&[frame(300, 0), frame(200, 167)]), [true, true]);
    assert_eq!(are_complete(&[frame(300, 0), frame(200, 168)]), [true, false]);
    // Also if the beginning of its own data is missing.
    assert_eq!(are_complete(&[frame(500, 200), frame(200, 167)]), [false, true]);
    assert_eq!(are_complete(&[frame(500, 200), frame(200, 168)]), [false, false]);
    // The frames are shorter than the data in front of them, so that it reaches
    // back over more than one. Each has room for 396 bytes.
    let short = |bytes: usize, begin: u32| {
        let (mut head, main) = MONO_44.parts(&[filled(bytes)[0].clone(), vec![draft(&[])]], [0; 2], begin);
        head[2] = 0x90;
        fill([&head, main.get(begin as usize..).unwrap_or(&[])].concat())
    };
    // The data of the first frame ends 50 bytes in front of it.
    assert_eq!(are_complete(&[short(50, 100), short(400, 446), short(300, 442)]), [false, false, true]);
    assert_eq!(are_complete(&[short(50, 100), short(400, 446), short(300, 443)]), [false, false, false]);
}

#[test]
fn a_checksum_lies_before_the_side_information() {
    for mode in [MONO, STEREO, MS] {
        for rate in [0, 5] {
            let kind = Kind { rate, mode, has_checksum: false };
            let granules = [vec![draft(&values(0, 200)); kind.channels()]];
            assert_eq!(Kind { has_checksum: true, ..kind }.sound(&granules), kind.sound(&granules));
        }
    }
}

#[test]
fn a_group_that_is_cut_off_does_not_count() {
    let lines: Vec<i32> = (0..40).map(|i| 1 - i % 3).collect();
    let coded = |lines: &[i32], filling: Bits| MONO_44.sound(&[vec![Draft { big: 8, groups: 1, filling, ..draft(lines) }]]);
    // The code of the group 1 1 1 1 is 0000. Its signs are missing.
    assert_eq!(coded(&lines, vec![(0, 4), (0, 3)]), coded(&lines, Vec::new()));
    assert_ne!(coded(&lines, vec![(0, 4), (0, 4)]), coded(&lines, Vec::new()));
}

#[test]
fn what_cannot_be_right() {
    let error = |draft: Draft| error_of(MONO_44.frame(&[vec![draft.clone()], vec![draft]]));
    let lines = values(0, 60);
    assert_eq!(error(draft(&lines)), "");
    // More values than lines, or a type of block that needs no flag.
    assert_eq!(error(draft(&[0; 578])), "invalid_bitstream");
    assert_eq!(error(Draft { block: 4, ..draft(&lines) }), "invalid_bitstream");
    // The codes 4 and 14 do not exist. They only matter where there are values.
    for code in [4, 14] {
        assert_eq!(error(Draft { codes: [31, code, 31], regions: [0, 0], ..draft(&lines) }), "invalid_bitstream");
        assert_eq!(error(Draft { codes: [31, 31, code], regions: [10, 7], ..draft(&lines) }), "");
    }
    // Values and factors that are cut off.
    let cut = |draft: Draft| {
        let mut frame = MONO_44.frame(&[vec![draft.clone()], vec![draft]]);
        // The length of the first granule: 12 bits behind 9 + 5 + 4 others.
        let length = (frame[6] as u16 & 0x3F) << 6 | frame[7] as u16 >> 2;
        let less = length - 1;
        frame[6] = frame[6] & 0xC0 | (less >> 6) as u8;
        frame[7] = (less << 2) as u8 | frame[7] & 3;
        error_of(frame)
    };
    assert_eq!(cut(draft(&lines)), "invalid_bitstream");
    assert_eq!(cut(Draft { sizes: 9, factors: vec![(1, 2); 21], ..draft(&[]) }), "invalid_bitstream");
    // A granule that does not fit into its frame.
    let mut frame = MONO_44.frame(&[vec![draft(&values(0, 500))], vec![draft(&values(0, 500))]]);
    frame[2] = 0x10;
    let length = Header::read(&frame).unwrap().length as usize;
    assert_eq!(error_of(frame[..length].to_vec()), "invalid_bitstream");
    // Two types of blocks in joint stereo.
    for (mode, expected) in [(STEREO, ""), (JOINT, ""), (MS, "invalid_bitstream"), (INTENSITY, "invalid_bitstream")] {
        for right in [(1, false), (SHORT, false), (SHORT, true)] {
            let left = Draft { block: SHORT, ..draft(&[1]) };
            let granules = vec![left.clone(), Draft { block: right.0, is_mixed: right.1, ..left.clone() }];
            let expected = if right == (SHORT, false) { "" } else { expected };
            assert_eq!(error_of(Kind { mode, ..MONO_44 }.frame(&[granules.clone(), granules])), expected, "{mode} {right:?}");
        }
    }
    // Mixed blocks exist only down to 16 kHz.
    let mixed = Draft { block: SHORT, is_mixed: true, ..draft(&[1]) };
    for rate in 3..9 {
        let expected = if rate < 6 { "" } else { "unsupported_format" };
        assert_eq!(error_of(Kind { rate, ..MONO_44 }.frame(&[vec![mixed.clone()]])), expected);
    }
    // Another layer, and less than a frame.
    let frame = MONO_44.frame(&[vec![draft(&[])], vec![draft(&[])]]);
    let mut other = frame.clone();
    other[1] = 0xFD;
    assert_eq!(All::default().decode(&other, &mut [Vec::new()]).unwrap_err().code, "unsupported_format");
    assert_eq!(All::default().decode(&frame[..500], &mut [Vec::new()]).unwrap_err().code, "unsupported_format");
}

// ===================== A known signal =====================

/// What the synthesis makes of a 1 in a subband, at the first of 18 times.
fn response(subband: usize) -> Vec<f64> {
    let mut state = State { overlap: [0.0; LINES], rows: [0.0; 15 * ROW] };
    let (mut samples, mut out) = ([0.0; LINES], Vec::new());
    samples[WIDTH * subband] = 1.0;
    state.synthesize(&mut samples, &mut out);
    out.into_iter().map(f64::from).collect()
}

/// The window that all subbands have in common, times 32: the response of a
/// subband is this window times a cosine.
fn window_of_the_synthesis() -> [f64; 513] {
    let cosine = |subband: usize, n: usize| (((2 * subband + 1) * (n + 16)) as f64 * std::f64::consts::PI / 64.0).cos();
    let responses: Vec<_> = (0..32).map(response).collect();
    // Where the cosine is 0 for all subbands, the other half tells the value.
    let mut window = [0.0; 513];
    for n in 0..512 {
        let best = (0..32).max_by(|a, b| cosine(*a, n).abs().total_cmp(&cosine(*b, n).abs())).unwrap();
        if n % 64 != 16 {
            window[n] = responses[best][n] / cosine(best, n);
        }
    }
    (16..512).step_by(64).for_each(|n| window[n] = window[512 - n]);
    for (subband, response) in responses.iter().enumerate() {
        for (n, value) in response.iter().enumerate() {
            let expected = if n < 512 { window[n] * cosine(subband, n) } else { 0.0 };
            assert!((value - expected).abs() < 3e-6, "{subband} {n}: {value}, not {expected}");
        }
    }
    assert!((0..=512).all(|n| (window[n] - window[512 - n]).abs() < 3e-6));
    window
}

/// Code a signal with these blocks, by the formulas for the encoder.
fn encode(kind: Kind, signal: &[f64], blocks: &[(usize, bool)]) -> Vec<Vec<u8>> {
    use std::f64::consts::PI;
    let window = window_of_the_synthesis();
    let mut history = vec![[0.0; 36]; 32];
    let mut drafts = Vec::new();
    for (granule, &(block, is_mixed)) in blocks.iter().enumerate() {
        for time in 0..WIDTH {
            let last = LINES * granule + 32 * time + 31;
            for (subband, history) in history.iter_mut().enumerate() {
                let value = |n: usize| {
                    let angle = (2 * subband + 1) as f64 * (n as f64 - 16.0) * PI / 64.0;
                    last.checked_sub(n).and_then(|at| signal.get(at)).unwrap_or(&0.0) * window[n] / 64.0 * angle.cos()
                };
                let sum: f64 = (0..512).map(value).sum();
                history[WIDTH + time] = if subband % 2 == 1 && time % 2 == 1 { -sum } else { sum };
            }
        }
        let mut lines = [0.0; LINES];
        for (subband, history) in history.iter_mut().enumerate() {
            let is_normal = is_mixed && subband < 2;
            if block != SHORT || is_normal {
                let kind = if is_normal { 0 } else { block };
                for line in 0..WIDTH {
                    let value = |i: usize| history[i] * shape(kind, i) * (PI / 72.0 * ((2 * i + 19) * (2 * line + 1)) as f64).cos();
                    lines[WIDTH * subband + line] = (0..36).map(value).sum::<f64>() / 9.0;
                }
            } else {
                for (window, line) in (0..3).flat_map(|window| (0..6).map(move |line| (window, line))) {
                    let value = |i: usize| history[6 + 6 * window + i] * shape(SHORT, i) * (PI / 24.0 * ((2 * i + 7) * (2 * line + 1)) as f64).cos();
                    lines[WIDTH * subband + 3 * line + window] = (0..12).map(value).sum::<f64>() / 3.0;
                }
            }
            history.copy_within(WIDTH.., 0);
        }
        let borders = if block != SHORT { 31 } else { is_mixed as usize };
        for border in (1..=borders).map(|subband| subband * WIDTH) {
            for (i, c) in [-0.6, -0.535, -0.33, -0.185, -0.095, -0.041, -0.0142, -0.0037f64].into_iter().enumerate() {
                let (straight, crossed) = (1.0 / (1.0 + c * c).sqrt(), c / (1.0 + c * c).sqrt());
                let (low, high) = (lines[border - 1 - i], lines[border + i]);
                (lines[border - 1 - i], lines[border + i]) = (low * straight + high * crossed, high * straight - low * crossed);
            }
        }
        // In the order of the bands, each with its three windows.
        let first = if is_mixed { 36 } else { 0 };
        let mut ordered = lines[..if block == SHORT { first } else { LINES }].to_vec();
        for (place, window) in places(kind.rate, (block, is_mixed)).iter().filter(|place| place.1.is_some()) {
            let window = window.unwrap();
            let start = place.start - window * place.len();
            ordered.extend((0..place.len()).map(|i| lines[start + 3 * i + window]));
        }
        drafts.push(vec![quantized(kind, &ordered, block, is_mixed)]);
    }
    drafts.chunks(kind.granules()).map(|granules| kind.frame(granules)).collect()
}

/// The windows of the encoder.
fn shape(block: usize, i: usize) -> f64 {
    let sine = |i: usize, length: f64| (std::f64::consts::PI / length * (i as f64 + 0.5)).sin();
    match (block, i) {
        (SHORT, _) => sine(i, 12.0),
        (1, 18..24) | (3, 12..18) => 1.0,
        (1, 24..30) => sine(i - 18, 12.0),
        (3, 6..12) => sine(i - 6, 12.0),
        (1, 30..) | (3, ..6) => 0.0,
        _ => sine(i, 36.0),
    }
}

/// As exact as a granule of the largest frames allows.
fn quantized(kind: Kind, lines: &[f64], block: usize, is_mixed: bool) -> Draft {
    for gain in 0..=255 {
        let step = 2f64.powf((gain as f64 - 210.0) / 4.0);
        let values: Vec<i32> = lines.iter().map(|line| ((line.abs() / step).powf(0.75).round() * line.signum()) as i32).collect();
        if values.iter().any(|value| value.unsigned_abs() > 8206) {
            continue;
        }
        let end = values.iter().rposition(|value| *value != 0).map_or(0, |last| last + 1);
        let mut coded = Draft { gain, block, is_mixed, ..draft(&values[..end]) };
        // The shortest of some codes for each region.
        let [first, second] = coded.ends(kind.rate).map(|line| line.min(end));
        for (region, lines) in [0..first, first..second, second..end].into_iter().enumerate() {
            let most = values[lines.clone()].iter().map(|value| value.unsigned_abs()).max().unwrap_or(0);
            let fits = |code: &usize| CODES[*code].is_some_and(|((base, _), more)| most < base as u32 + if more > 0 { (1 << more) - 1 } else { 0 });
            let length = |code: &usize| values[lines.clone()].chunks(2).flat_map(|pair| coded.pair(*code, pair)).map(|bits| bits.1).sum::<u32>();
            coded.codes[region] = (0..32).filter(fits).min_by_key(length).unwrap();
        }
        if coded.main(kind.rate).iter().map(|bits| bits.1).sum::<u32>() < 3700 {
            return coded;
        }
    }
    unreachable!()
}

#[test]
fn a_known_signal_comes_back() {
    let sequences: [(&str, Vec<(usize, bool)>); 3] = [
        ("long", vec![(0, false); 12]),
        ("short", [0, 0, 1, 2, 3, 0, 1, 2, 2, 3, 1, 2, 3, 0].map(|block| (block, false)).to_vec()),
        ("mixed", [0, 0, 1, 2, 3, 0, 1, 2, 2, 3, 1, 2, 3, 0].map(|block| (block, block != 0)).to_vec()),
    ];
    for rate in [0, 4] {
        for (name, blocks) in &sequences {
            let kind = Kind { rate, ..MONO_44 };
            let tone = |i: usize, frequency: f64, level: f64| level * (frequency * i as f64 + level).sin();
            // One of them lies between the two lowest subbands.
            let tones = [(0.031, 0.3), (0.099, 0.2), (0.27, 0.2), (0.73, 0.1)];
            let signal: Vec<f64> =
                (0..LINES * blocks.len()).map(|i| tones.iter().map(|&(frequency, level)| tone(i, frequency, level)).sum()).collect();
            let out = decode(&encode(kind, &signal, blocks)).unwrap();
            // The filter banks of encoder and decoder take this long.
            let delay = 481 + LINES;
            let pairs = || signal[1152..].iter().zip(&out[0][1152 + delay..]).map(|(signal, out)| (signal, *out as f64));
            let noise: f64 = pairs().map(|(signal, out)| (signal - out).powi(2)).sum();
            let ratio = 10.0 * (pairs().map(|(signal, _)| signal * signal).sum::<f64>() / noise).log10();
            assert!(ratio > 60.0, "{rate} {name}: {ratio:.1} dB");
            println!("{rate} {name}: {ratio:.1} dB");
        }
    }
}
