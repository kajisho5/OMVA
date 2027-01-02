//! Layer III decoder ("MP3": ISO/IEC 11172-3 and 13818-3, and the lower sample
//! rates of MPEG-2.5). What it accepts and what it returns is stated in the
//! decode specification, §6.

use crate::bits::{BitReader, PrefixCode};
use crate::math::{cos_pi, exp2, power_4_3, sin_pi};
use crate::mp3_tables::*;
use crate::mpeg_audio::Header;
use crate::{corrupt, unsupported, PErr, R};
use std::ops::Range;
use std::sync::OnceLock;

/// The number of lines of a granule, and of samples that it gives.
const LINES: usize = 576;
/// The number of lines of a subband. There are 32 of them.
const WIDTH: usize = 18;
/// The most scale factors of a granule.
const FACTORS: usize = 39;

const SAMPLE_RATES: [u32; 9] = [44100, 48000, 32000, 22050, 24000, 16000, 11025, 12000, 8000];
/// The types of blocks.
const SHORT: usize = 2;

fn invalid(message: &str) -> PErr {
    corrupt("invalid_bitstream", message)
}

// ===================== Tables =====================

/// A scale factor band: its lines, its number, and its window in a short block.
struct Band {
    lines: Range<usize>,
    number: usize,
    window: Option<usize>,
}

struct Tables {
    /// The codes of pairs, how many values each of the two can have, and how
    /// many bits follow the value 15.
    pairs: Vec<Option<(PrefixCode, usize, u32)>>,
    groups: [PrefixCode; 2],
    /// x to the power of 4/3
    powers: Vec<f32>,
    /// By sample rate: the bands of a long, a short and a mixed block, in the
    /// order of the lines.
    bands: Vec<[Vec<Band>; 3]>,
    /// The factors of the inverse MDCT, for each line and each sample.
    long: [[f32; 36]; 18],
    short: [[f32; 12]; 6],
    /// Half the windows, by the type of block. A short block has 12 values.
    windows: [[f32; 36]; 4],
}

/// The largest absolute value of a line: 15 and 13 more bits.
const LARGEST: u32 = 15 + (1 << 13) - 1;

fn tables() -> &'static Tables {
    static TABLES: OnceLock<Tables> = OnceLock::new();
    TABLES.get_or_init(|| {
        let cosine = |lines: usize, sample: usize, line: usize| {
            cos_pi(((2 * sample + 1 + lines) * (2 * line + 1)) as f64 / (4 * lines) as f64) as f32
        };
        Tables {
            pairs: CODES
                .iter()
                .map(|code| code.map(|((base, codes), more)| (PrefixCode::new(codes.iter().copied()), base, more)))
                .collect(),
            groups: GROUPS.map(PrefixCode::new),
            powers: (0..=LARGEST).map(|x| power_4_3(x) as f32).collect(),
            bands: (0..SAMPLE_RATES.len()).map(|rate| [bands(rate, 22, 13), bands(rate, 0, 0), bands(rate, long_bands(rate), 3)]).collect(),
            long: std::array::from_fn(|line| std::array::from_fn(|sample| cosine(18, sample, line))),
            short: std::array::from_fn(|line| std::array::from_fn(|sample| cosine(6, sample, line))),
            windows: std::array::from_fn(|block| std::array::from_fn(|sample| (0.5 * window(block, sample)) as f32)),
        }
    })
}

/// How many long bands a mixed block has. They cover two subbands.
fn long_bands(rate: usize) -> usize {
    if rate < 3 { 8 } else { 6 }
}

/// `long` bands, then the short ones from `short` on, each with three windows.
fn bands(rate: usize, long: usize, short: usize) -> Vec<Band> {
    let mut start = 0;
    let mut band = |width: usize, number: usize, window: Option<usize>| {
        start += width;
        Band { lines: start - width..start, number, window }
    };
    let mut bands: Vec<Band> = (0..long).map(|number| band(LONG_BANDS[rate][number], number, None)).collect();
    bands.extend((3 * short..39).map(|i| band(SHORT_BANDS[rate][i / 3], i / 3, Some(i % 3))));
    bands
}

/// The window for a sample of a block.
fn window(block: usize, sample: usize) -> f64 {
    let sine = |length: usize, sample: usize| sin_pi((2 * sample + 1) as f64 / (4 * length) as f64);
    match (block, sample) {
        (1, 18..24) | (3, 12..18) => 1.0,
        (1, 24..30) => sine(6, sample - 18),
        (3, 6..12) => sine(6, sample - 6),
        (1, 30..) | (3, 0..6) | (SHORT, 12..) => 0.0,
        (SHORT, _) => sine(6, sample),
        _ => sine(18, sample),
    }
}

// ===================== Side information =====================

/// What the header of a frame states, as far as decoding needs it.
#[derive(Clone)]
struct Frame {
    /// The place of the sample rate in [`SAMPLE_RATES`]. From 3 on it is MPEG-2.
    rate: usize,
    channels: usize,
    /// Joint stereo: whether bands without values in the right channel are
    /// multiples of the left one, and whether the others are M/S.
    is_intensity: bool,
    is_ms: bool,
    /// Where the side information begins.
    side: usize,
}

impl Frame {
    fn read(data: &[u8]) -> R<Frame> {
        let header = Header::read(data).filter(|header| header.layer == 3 && data.len() >= header.length as usize);
        let rate = header.and_then(|header| SAMPLE_RATES.iter().position(|&rate| rate == header.sample_rate));
        let (Some(header), Some(rate)) = (header, rate) else {
            return Err(unsupported("unsupported_format", "not a frame of MPEG audio layer III"));
        };
        let joint = if data[3] >> 6 == 1 { data[3] >> 4 & 3 } else { 0 };
        Ok(Frame {
            rate,
            channels: header.channels as usize,
            is_intensity: joint & 1 == 1,
            is_ms: joint & 2 == 2,
            // A checksum lies in between.
            side: if data[1] & 1 == 0 { 6 } else { 4 },
        })
    }

    fn is_first_version(&self) -> bool {
        self.rate < 3
    }

    /// The length of the side information in bytes.
    fn side_length(&self) -> usize {
        match (self.is_first_version(), self.channels) {
            (true, 1) => 17,
            (true, _) => 32,
            (false, 1) => 9,
            (false, _) => 17,
        }
    }
}

/// How a channel of a granule is coded.
#[derive(Clone, Default)]
struct Granule {
    /// The length of its main data in bits.
    length: usize,
    gain: i32,
    /// This stands for the sizes of the scale factors.
    sizes: u32,
    /// 0: long, 1: leads over to short ones, 2: short, 3: leads back
    block: usize,
    /// The two lowest subbands have a long block with a normal window.
    is_mixed: bool,
    /// Which codes the pairs have, and the line at which each of them ends.
    codes: [usize; 3],
    ends: [usize; 3],
    /// Which code the groups of four have.
    groups: usize,
    /// How far each window of a short block is attenuated, in steps of the gain.
    attenuation: [i32; 3],
    is_emphasized: bool,
    /// The steps of the gain for a scale factor: 2 to the power of this.
    shift: u32,
}

impl Granule {
    fn read(bits: &mut BitReader, frame: &Frame) -> R<Granule> {
        let mut granule = Granule { length: bits.read(12)? as usize, ..Granule::default() };
        let lines = 2 * bits.read(9)? as usize;
        if lines > LINES {
            return Err(invalid("more big values than a granule has lines"));
        }
        // With M/S alone, the factor of the square root of 1/2 is in the gain.
        let ms = if frame.is_ms && !frame.is_intensity { 2 } else { 0 };
        granule.gain = bits.read(8)? as i32 - 210 - ms;
        granule.sizes = bits.read(if frame.is_first_version() { 4 } else { 9 })?;
        let long = |count: usize| LONG_BANDS[frame.rate].iter().take(count).sum::<usize>();
        let ends;
        if bits.flag()? {
            granule.block = bits.read(2)? as usize;
            granule.is_mixed = bits.flag()?;
            if granule.block == 0 {
                return Err(invalid("window switching with the block type 0"));
            }
            if granule.block == SHORT && granule.is_mixed && frame.rate >= 6 {
                let message = "mixed blocks with a sample rate below 16000 Hz, on whose meaning decoders do not agree";
                return Err(unsupported("unsupported_format", message));
            }
            granule.codes = [bits.read(5)? as usize, bits.read(5)? as usize, 0];
            granule.attenuation = [bits.read(3)?, bits.read(3)?, bits.read(3)?].map(|steps| 8 * steps as i32);
            // Three bands of a short block, also of a mixed one.
            let first = if granule.block == SHORT { 9 * SHORT_BANDS[frame.rate][0] } else { long(8) };
            ends = [first, LINES, LINES];
        } else {
            granule.codes = [bits.read(5)? as usize, bits.read(5)? as usize, bits.read(5)? as usize];
            let (first, second) = (bits.read(4)? as usize + 1, bits.read(3)? as usize + 1);
            ends = [long(first), long(first + second), LINES];
        }
        granule.ends = ends.map(|end| end.min(lines));
        granule.is_emphasized = frame.is_first_version() && bits.flag()?;
        granule.shift = 1 + bits.read(1)?;
        granule.groups = bits.read(1)? as usize;
        Ok(granule)
    }

    fn bands(&self, frame: &Frame) -> &'static [Band] {
        &tables().bands[frame.rate][match self.block {
            SHORT => 1 + self.is_mixed as usize,
            _ => 0,
        }]
    }
}

/// The side information of a frame.
#[derive(Clone)]
struct Side {
    /// How many bytes in front of the frame its main data begins.
    begin: usize,
    /// For each channel, which scale factors of the first granule also hold for
    /// the second one: a bit for each of four groups.
    shared: [u32; 2],
    granules: Vec<[Granule; 2]>,
}

impl Side {
    fn read(data: &[u8], frame: &Frame) -> R<Side> {
        let mut bits = BitReader::new(data);
        let (is_first, is_single) = (frame.is_first_version(), frame.channels == 1);
        let begin = bits.read(if is_first { 9 } else { 8 })? as usize;
        bits.skip(match (is_first, is_single) {
            (true, true) => 5,
            (true, false) => 3,
            (false, _) => frame.channels,
        })?;
        let mut shared = [0; 2];
        for shared in shared.iter_mut().take(if is_first { frame.channels } else { 0 }) {
            *shared = bits.read(4)?;
        }
        let mut granules = Vec::new();
        for _ in 0..1 + is_first as usize {
            let mut channels = [Granule::default(), Granule::default()];
            for granule in &mut channels[..frame.channels] {
                *granule = Granule::read(&mut bits, frame)?;
            }
            let [left, right] = &channels;
            if (frame.is_ms || frame.is_intensity) && (left.block, left.is_mixed) != (right.block, right.is_mixed) {
                return Err(invalid("joint stereo with two types of blocks"));
            }
            granules.push(channels);
        }
        Ok(Side { begin, shared, granules })
    }
}

// ===================== Main data =====================

/// The scale factors of a granule, in the order of its bands. The highest bands
/// have none: theirs are 0.
#[derive(Clone, Copy)]
struct Factors {
    values: [u8; FACTORS],
    /// Whether a value says that the band is not intensity coded.
    is_plain: [bool; FACTORS],
    is_emphasized: bool,
}

/// Read the scale factors. `shared` has a bit for each group of long bands for
/// which those of the first granule, `before`, hold. `is_position`: in this
/// channel they can stand for the positions of intensity stereo.
fn read_factors(
    bits: &mut BitReader,
    granule: &Granule,
    frame: &Frame,
    (before, shared): (Option<&Factors>, u32),
    is_position: bool,
) -> R<Factors> {
    let mut factors =
        Factors { values: [0; FACTORS], is_plain: [false; FACTORS], is_emphasized: granule.is_emphasized };
    let kind = if granule.block == SHORT { 1 + granule.is_mixed as usize } else { 0 };
    // How many factors have which size.
    let groups: [(usize, u32); 4];
    if frame.is_first_version() {
        let (lower, upper) = FACTOR_SIZES[granule.sizes as usize];
        groups = [[(6, lower), (5, lower), (5, upper), (5, upper)], [(18, lower), (18, upper), (0, 0), (0, 0)], [(17, lower), (18, upper), (0, 0), (0, 0)]][kind];
    } else {
        let split = |value: u32, [b, c, d]: [u32; 3]| [value / b / c / d, value / c / d % b, value / d % c, value % d];
        let (division, sizes) = match (is_position, granule.sizes, granule.sizes / 2) {
            (false, sizes @ 0..400, _) => (0, split(sizes, [5, 4, 4])),
            (false, sizes @ 400..500, _) => (1, split(sizes - 400, [5, 4, 1])),
            (false, sizes, _) => (2, split(sizes - 500, [3, 1, 1])),
            (true, _, sizes @ 0..180) => (3, split(sizes, [6, 6, 1])),
            (true, _, sizes @ 180..244) => (4, split(sizes - 180, [4, 4, 1])),
            (true, _, sizes) => (5, split(sizes - 244, [3, 1, 1])),
        };
        factors.is_emphasized = division == 2;
        let counts = FACTOR_COUNTS[division][kind];
        groups = std::array::from_fn(|i| (counts[i], sizes[i]));
    }
    let mut start = 0;
    for (i, (count, size)) in groups.into_iter().enumerate() {
        let place = start..start + count;
        start += count;
        if kind == 0 && shared >> (3 - i) & 1 == 1 {
            let before = before.ok_or_else(|| invalid("scale factors of a granule that has none for long bands"))?;
            factors.values[place.clone()].copy_from_slice(&before.values[place]);
            continue;
        }
        for place in place {
            let value = bits.read(size)?;
            factors.values[place] = value as u8;
            factors.is_plain[place] = size > 0 && value == (1 << size) - 1;
        }
    }
    if frame.is_first_version() {
        factors.is_plain = factors.values.map(|value| value >= 7);
    }
    Ok(factors)
}

/// Read the lines of a granule as integers, up to the end of `bits`.
fn read_lines(bits: &mut BitReader, granule: &Granule) -> R<[i32; LINES]> {
    let mut lines = [0i32; LINES];
    let mut start = 0;
    for (&code, &end) in granule.codes.iter().zip(&granule.ends) {
        let place = start..end.max(start);
        start = place.end;
        if place.is_empty() || code == 0 {
            continue;
        }
        let (code, base, more) = tables().pairs[code].as_ref().ok_or_else(|| invalid("a code that does not exist"))?;
        for pair in lines[place].chunks_exact_mut(2) {
            let symbol = code.read(bits)?;
            for (line, mut value) in pair.iter_mut().zip([symbol / base, symbol % base]) {
                if value == 15 {
                    value += bits.read(*more)? as usize;
                }
                if value > 0 {
                    *line = if bits.flag()? { -(value as i32) } else { value as i32 };
                }
            }
        }
    }
    // Then groups of four values that are 0 or 1. What remains behind them is
    // filling. Some encoders leave a group there that is cut off.
    let code = &tables().groups[granule.groups];
    for group in lines[start..].chunks_exact_mut(4) {
        let mut next = [0i32; 4];
        let mut read = || {
            let symbol = code.read(bits)?;
            for (i, value) in next.iter_mut().enumerate() {
                if symbol >> (3 - i) & 1 == 1 {
                    *value = if bits.flag()? { -1 } else { 1 };
                }
            }
            R::Ok(())
        };
        if read().is_err() {
            break;
        }
        group.copy_from_slice(&next);
    }
    Ok(lines)
}

/// The values of the lines.
fn scaled(whole: &[i32; LINES], granule: &Granule, factors: &Factors, bands: &[Band]) -> [f32; LINES] {
    let powers = &tables().powers;
    let mut lines = [0.0; LINES];
    for (band, &factor) in bands.iter().zip(&factors.values) {
        let factor = factor as i32;
        let steps = match band.window {
            None => (factor + if factors.is_emphasized { EMPHASIS[band.number] } else { 0 }) << granule.shift,
            Some(window) => granule.attenuation[window] + (factor << granule.shift),
        };
        let whole = &whole[band.lines.clone()];
        if whole.iter().any(|&value| value != 0) {
            let scale = exp2(0.25 * (granule.gain - steps) as f64) as f32;
            for (line, &value) in lines[band.lines.clone()].iter_mut().zip(whole) {
                let size = powers[value.unsigned_abs() as usize] * scale;
                *line = if value < 0 { -size } else { size };
            }
        }
    }
    lines
}

// ===================== Joint stereo =====================

/// Turn mid and side, or the sum of both channels and their positions, into the
/// left and the right channel. `granule`, `factors` and `bands` are those of the
/// right channel.
fn separate(
    [left, right]: &mut [[f32; LINES]; 2],
    frame: &Frame,
    granule: &Granule,
    factors: &Factors,
    bands: &[Band],
) {
    let mix = |left: &mut [f32], right: &mut [f32], factor: f32| {
        for (left, right) in left.iter_mut().zip(right) {
            (*left, *right) = ((*left + *right) * factor, (*left - *right) * factor);
        }
    };
    if !frame.is_intensity {
        return mix(left, right, 1.0);
    }
    // The bands above the last one with values in the right channel, for each
    // window on its own.
    let mut has_values = [false; 3];
    for (i, band) in bands.iter().enumerate().rev() {
        let (left, right) = (&mut left[band.lines.clone()], &mut right[band.lines.clone()]);
        let windows = &mut has_values[band.window.map_or(0..3, |window| window..window + 1)];
        let is_coded = windows.contains(&true) || right.iter().any(|&line| line != 0.0);
        windows.fill(is_coded);
        // The highest band has no factor. It shares the one below it.
        let i = match band.window {
            None if band.number == 21 => i - 1,
            Some(_) if band.number == 12 => i - 3,
            _ => i,
        };
        if !is_coded && !factors.is_plain[i] {
            let position = factors.values[i] as usize;
            let factors = match frame.is_first_version() {
                true => (PAN[position], PAN[6 - position]),
                false => {
                    let step = -(1 + (granule.sizes & 1) as i32) * position.div_ceil(2) as i32;
                    let factor = exp2(0.25 * step as f64) as f32;
                    if position % 2 == 1 { (factor, 1.0) } else { (1.0, factor) }
                }
            };
            for (left, right) in left.iter_mut().zip(right) {
                (*left, *right) = (*left * factors.0, *left * factors.1);
            }
        } else if frame.is_ms {
            mix(left, right, std::f32::consts::FRAC_1_SQRT_2);
        }
    }
}

// ===================== The filter bank =====================

/// Put the lines of the three windows of each short band next to each other.
fn interleave(lines: &mut [f32; LINES], bands: &[Band]) {
    let first = bands.iter().filter(|band| band.window == Some(0));
    for Range { start, end } in first.map(|band| band.lines.clone()) {
        let (width, before) = (end - start, *lines);
        for (i, line) in lines[start..start + 3 * width].iter_mut().enumerate() {
            *line = before[start + i % 3 * width + i / 3];
        }
    }
}

/// Undo the aliasing between the subbands of long blocks.
fn reduce_aliases(lines: &mut [f32; LINES], granule: &Granule) {
    let count = match (granule.block, granule.is_mixed) {
        (SHORT, false) => 0,
        (SHORT, true) => 1,
        _ => 31,
    };
    for border in (1..=count).map(|subband| subband * WIDTH) {
        for (i, (straight, crossed)) in ALIAS.into_iter().enumerate() {
            let (low, high) = (lines[border - 1 - i], lines[border + i]);
            lines[border - 1 - i] = low * straight - high * crossed;
            lines[border + i] = low * crossed + high * straight;
        }
    }
}

/// What a channel hands over to the next granule.
struct State {
    /// The second half of the last block of each subband.
    overlap: [f32; LINES],
    /// The last rows of the synthesis.
    rows: [f32; 15 * ROW],
}

impl State {
    /// The samples of the subbands: from the lines of each one, its 18 samples.
    fn subbands(&mut self, lines: &[f32; LINES], granule: &Granule) -> [f32; LINES] {
        let Tables { long, short, windows, .. } = tables();
        let mut samples = [0.0; LINES];
        let subbands = lines.chunks_exact(WIDTH).zip(samples.chunks_exact_mut(WIDTH)).zip(self.overlap.chunks_exact_mut(WIDTH));
        for (subband, ((lines, samples), overlap)) in subbands.enumerate() {
            let mut block = [0.0f32; 2 * WIDTH];
            let is_normal = granule.is_mixed && subband < 2;
            if granule.block != SHORT || is_normal {
                for (line, factors) in lines.iter().zip(long) {
                    block.iter_mut().zip(factors).for_each(|(sample, factor)| *sample += line * factor);
                }
                let window = &windows[if is_normal { 0 } else { granule.block }];
                block.iter_mut().zip(window).for_each(|(sample, factor)| *sample *= factor);
            } else {
                for window in 0..3 {
                    let mut part = [0.0f32; 12];
                    for (lines, factors) in lines.chunks_exact(3).zip(short) {
                        part.iter_mut().zip(factors).for_each(|(sample, factor)| *sample += lines[window] * factor);
                    }
                    for (sample, (value, factor)) in block[6 + 6 * window..].iter_mut().zip(part.iter().zip(&windows[SHORT])) {
                        *sample += value * factor;
                    }
                }
            }
            let (now, later) = block.split_at(WIDTH);
            for (i, (sample, (now, before))) in samples.iter_mut().zip(now.iter().zip(overlap.iter())).enumerate() {
                let sum = now + before;
                // The odd subbands are mirrored.
                *sample = if subband % 2 == 1 && i % 2 == 1 { -sum } else { sum };
            }
            overlap.copy_from_slice(later);
        }
        samples
    }

    /// The sound from the samples of the subbands.
    fn synthesize(&mut self, samples: &mut [f32; LINES], out: &mut Vec<f32>) {
        transform(samples);
        let mut rows = [0.0; (15 + 18) * ROW];
        rows[..15 * ROW].copy_from_slice(&self.rows);
        let mut sound = [0.0; LINES];
        for step in (0..WIDTH).step_by(2) {
            let at = |subband: usize, later: usize| samples[WIDTH * subband + step + later];
            let rows = &mut rows[step * ROW..];
            let new = 15 * ROW;
            rows[new + 30] = at(16, 0);
            rows[new + 31] = at(0, 0);
            rows[new + ROW + 30] = at(16, 1);
            rows[new + ROW + 31] = at(0, 1);
            let sound = &mut sound[32 * step..][..64];
            for later in 0..2 {
                let column = |slot: usize| -> [f32; 15] { std::array::from_fn(|k| rows[(k + later) * ROW + 30 + slot]) };
                (sound[32 * later], sound[32 * later + 16]) = edges(column(0), column(1));
            }
            for (i, factors) in (0..15).rev().zip(WINDOW.chunks_exact(16)) {
                rows[new + 2 * i] = at(31 - i, 0);
                rows[new + 2 * i + 1] = at(31 - i, 1);
                rows[new + ROW + 2 * i] = at(1 + i, 1);
                rows[new - ROW + 2 * i + 1] = at(1 + i, 0);
                let (mut a, mut b) = ([0.0f32; 2], [0.0f32; 2]);
                for (k, factors) in factors.chunks_exact(2).enumerate() {
                    for slot in 0..2 {
                        let late = rows[new - k * ROW + 2 * i + slot];
                        let early = rows[k * ROW + 2 * i + slot];
                        let sum = late * factors[1] + early * factors[0];
                        let difference = late * factors[0] - early * factors[1];
                        if k == 0 {
                            (a[slot], b[slot]) = (difference, sum);
                        } else {
                            b[slot] += sum;
                            a[slot] += if k % 2 == 1 { -difference } else { difference };
                        }
                    }
                }
                sound[15 - i] = a[0];
                sound[17 + i] = b[0];
                sound[47 - i] = a[1];
                sound[49 + i] = b[1];
            }
        }
        self.rows.copy_from_slice(&rows[18 * ROW..]);
        out.extend(sound.iter().map(|sample| sample * (1.0 / 32768.0)));
    }
}

/// The length of a row of the synthesis: 16 subbands at two times.
const ROW: usize = 32;

/// The first and the middle one of 32 samples, from a column of the rows.
fn edges(z: [f32; 15], y: [f32; 15]) -> (f32, f32) {
    let mut first = (z[14] - z[0]) * 29.0;
    first += (z[1] + z[13]) * 213.0;
    first += (z[12] - z[2]) * 459.0;
    first += (z[3] + z[11]) * 2037.0;
    first += (z[10] - z[4]) * 5153.0;
    first += (z[5] + z[9]) * 6574.0;
    first += (z[8] - z[6]) * 37489.0;
    first += z[7] * 75038.0;
    let mut middle = y[14] * 104.0;
    middle += y[12] * 1567.0;
    middle += y[10] * 9727.0;
    middle += y[8] * 64019.0;
    middle += y[6] * -9975.0;
    middle += y[4] * -45.0;
    middle += y[2] * 146.0;
    middle += y[0] * -5.0;
    (first, middle)
}

/// A cosine transform over the 32 subbands, for each of the 18 times.
fn transform(samples: &mut [f32; LINES]) {
    for time in 0..WIDTH {
        let at = |subband: usize| samples[time + subband * WIDTH];
        let mut parts = [[0.0f32; 8]; 4];
        for (i, secants) in SECANTS.chunks_exact(3).enumerate() {
            let (x0, x1, x2, x3) = (at(i), at(15 - i), at(16 + i), at(31 - i));
            let (t0, t1) = (x0 + x3, x1 + x2);
            let (t2, t3) = ((x1 - x2) * secants[0], (x0 - x3) * secants[1]);
            parts[0][i] = t0 + t1;
            parts[1][i] = (t0 - t1) * secants[2];
            parts[2][i] = t3 + t2;
            parts[3][i] = (t3 - t2) * secants[2];
        }
        for part in &mut parts {
            *part = eighth(*part);
        }
        for i in 0..8 {
            let next = |part: usize| parts[part].get(i + 1).copied();
            let (third, fourth) = (parts[2][i], parts[3][i]);
            let row = match (next(1), next(2), next(3)) {
                (Some(second), Some(third_next), Some(fourth_next)) => [
                    parts[0][i],
                    third + fourth + fourth_next,
                    parts[1][i] + second,
                    third_next + fourth + fourth_next,
                ],
                _ => [parts[0][i], third + fourth, parts[1][i], fourth],
            };
            for (k, value) in row.into_iter().enumerate() {
                samples[time + (4 * i + k) * WIDTH] = value;
            }
        }
    }
}

/// The transform for eight values.
fn eighth(x: [f32; 8]) -> [f32; 8] {
    const HALF: f32 = 0.70710677;
    let (a0, a7) = (x[0] + x[7], x[0] - x[7]);
    let (a1, a6) = (x[1] + x[6], x[1] - x[6]);
    let (a2, a5) = (x[2] + x[5], x[2] - x[5]);
    let (a3, a4) = (x[3] + x[4], x[3] - x[4]);
    let (b0, b3) = (a0 + a3, a0 - a3);
    let (b1, b2) = (a1 + a2, a1 - a2);
    let c = (b2 + b3) * HALF;
    let mut d = a4 + a5;
    let e = (a5 + a6) * HALF;
    let mut f = a6 + a7;
    d -= f * 0.198912367;
    f += d * 0.382683432;
    d -= f * 0.198912367;
    let (g, h) = (a7 - e, a7 + e);
    [
        b0 + b1,
        (h + f) * 0.50979561,
        (b3 + c) * 0.54119611,
        (g - d) * 0.60134488,
        (b0 - b1) * HALF,
        (g + d) * 0.89997619,
        (b3 - c) * 1.30656302,
        (h - f) * 2.56291556,
    ]
}

// ===================== The decoder =====================

/// The main data that the frames so far have left unused.
#[derive(Default)]
pub struct Reservoir(Vec<u8>);

/// A frame with all of its data.
#[derive(Clone)]
pub struct Unit {
    frame: Frame,
    side: Side,
    /// `None` if the beginning is not in the frames so far.
    main: Option<Vec<u8>>,
}

impl Unit {
    pub fn is_complete(&self) -> bool {
        self.main.is_some()
    }
}

impl Reservoir {
    /// Collect the data of the next frame. It can lie in many frames before.
    pub fn next(&mut self, data: &[u8]) -> R<Unit> {
        let frame = Frame::read(data)?;
        let main = frame.side + frame.side_length();
        let (Some(side), Some(main)) = (data.get(frame.side..main), data.get(main..)) else {
            return Err(invalid("a frame that is too short for its side information"));
        };
        let side = Side::read(side, &frame)?;

        // The main data starts in the reservoir, if its beginning is there. It
        // can even end in front of all that is there.
        let length = side.granules.iter().flatten().map(|granule| granule.length).sum::<usize>().div_ceil(8);
        let start = self.0.len().checked_sub(side.begin);
        let end = (self.0.len() + length).saturating_sub(side.begin);
        self.0.extend_from_slice(main);
        if end > self.0.len() {
            return Err(invalid("a granule reaches beyond the main data of its frame"));
        }
        let main = start.map(|start| self.0[start..end].to_vec());
        // The next frame can refer to what lies behind this one.
        self.0.drain(..end);
        Ok(Unit { frame, side, main })
    }
}

/// How many frames in front of a frame its samples depend on, apart from their
/// main data. The lines of a granule reach into the next one, and its samples
/// into the one behind that. A frame can have only one granule.
pub const RUN_UP: usize = 2;

/// How many bytes in front of a frame its main data can begin (main_data_begin), and how
/// many bytes of each frame are not main data: the header, the checksum and the side
/// information.
pub fn reach(sample_rate: u32, channels: u32) -> (u32, u32) {
    match (sample_rate >= 32_000, channels) {
        (true, 1) => (511, 6 + 17),
        (true, _) => (511, 6 + 32),
        (false, 1) => (255, 6 + 9),
        (false, _) => (255, 6 + 17),
    }
}

pub struct Decoder {
    channels: [State; 2],
}

impl Default for Decoder {
    fn default() -> Decoder {
        Decoder::new()
    }
}

impl Decoder {
    pub fn new() -> Decoder {
        let state = || State { overlap: [0.0; LINES], rows: [0.0; 15 * ROW] };
        Decoder { channels: [state(), state()] }
    }

    /// Decode a frame. Adds 576 samples per granule to each channel of `out`.
    /// Without its data its lines are 0.
    pub fn decode(&mut self, unit: &Unit, out: &mut [Vec<f32>]) -> R<()> {
        let Unit { frame, side, main } = unit;
        let mut bits = BitReader::new(main.as_deref().unwrap_or_default());
        let mut first = [None; 2];
        for (i, granules) in side.granules.iter().enumerate() {
            let mut lines = [[0.0f32; LINES]; 2];
            let mut factors = [None; 2];
            for (channel, granule) in granules[..frame.channels].iter().enumerate().filter(|_| unit.is_complete()) {
                let mut part = bits.part(granule.length)?;
                let is_position = channel == 1 && frame.is_intensity;
                let shared = (first[channel].as_ref(), if i == 1 { side.shared[channel] } else { 0 });
                let read = read_factors(&mut part, granule, frame, shared, is_position).and_then(|factors| {
                    Ok((scaled(&read_lines(&mut part, granule)?, granule, &factors, granule.bands(frame)), factors))
                });
                let (values, read) = read.map_err(|e| match e.code.as_str() {
                    "truncated" => invalid("scale factors or values beyond the end of their granule"),
                    _ => e,
                })?;
                lines[channel] = values;
                factors[channel] = Some(read);
            }
            if let (Some(factors), true) = (&factors[1], frame.is_ms || frame.is_intensity) {
                separate(&mut lines, frame, &granules[1], factors, granules[1].bands(frame));
            }
            // Only those of long bands can hold for the second granule, too.
            first = std::array::from_fn(|channel| factors[channel].filter(|_| granules[channel].block != SHORT));
            for (channel, out) in out[..frame.channels].iter_mut().enumerate() {
                let (granule, lines) = (&granules[channel], &mut lines[channel]);
                interleave(lines, granule.bands(frame));
                reduce_aliases(lines, granule);
                let mut samples = self.channels[channel].subbands(lines, granule);
                self.channels[channel].synthesize(&mut samples, out);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "mp3_tests.rs"]
pub mod tests;
