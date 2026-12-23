//! AAC-LC decoder for one and two channels (ISO/IEC 14496-3). What it accepts
//! and what it returns is stated in the decode specification, §5.

use crate::aac_tables::{
    BOOKS, LONG_BANDS, LONG_TNS_BANDS, SAMPLE_RATES, SF_HUFF, SHORT_BANDS, SHORT_TNS_BANDS, TNS_COEFFICIENTS,
};
use crate::bits::{BitReader, PrefixCode};
use crate::{corrupt, unsupported, PErr, R};
use std::f32::consts::PI;
use std::ops::Range;
use std::sync::OnceLock;

/// The number of samples per channel that a frame gives.
pub const FRAME: usize = 1024;
/// The number of lines of a short window. A frame has eight of them.
const WINDOW: usize = FRAME / 8;
/// The most groups of windows and scale factor bands that a frame can have.
const GROUPS: usize = 8;
const BANDS: usize = 51;

/// Values of the codebooks that do not stand for a code of spectral lines.
const ZERO: u8 = 0;
const NOISE: u8 = 13;
const OUT_OF_PHASE: u8 = 14;
const IN_PHASE: u8 = 15;

fn invalid(message: &str) -> PErr {
    corrupt("invalid_bitstream", message)
}

/// What an AudioSpecificConfig states.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Config {
    pub sample_rate: u32,
    pub channels: usize,
    /// The place of the sample rate in [`SAMPLE_RATES`].
    rate: usize,
}

impl Config {
    pub fn parse(asc: &[u8]) -> R<Config> {
        let mut bits = BitReader::new(asc);
        let object_type = match bits.read(5)? {
            31 => 32 + bits.read(6)?,
            object_type => object_type,
        };
        if object_type != 2 {
            return Err(unsupported("unsupported_profile", "only AAC-LC (object type 2) is supported"));
        }
        let index = match bits.read(4)? as usize {
            15 => {
                let rate = bits.read(24)?;
                let message = "explicit sample rate not in standard table";
                let index = SAMPLE_RATES.iter().position(|&known| known == rate);
                index.ok_or_else(|| unsupported("unsupported_sample_rate", message))?
            }
            index @ 0..=11 => index,
            _ => return Err(unsupported("unsupported_sample_rate", "sampling frequency index out of range")),
        };
        let channels = bits.read(4)? as usize;
        if !matches!(channels, 1 | 2) {
            let message = "only mono/stereo channel configs are supported";
            return Err(unsupported("unsupported_channel_config", message));
        }
        if bits.flag()? {
            return Err(unsupported("unsupported_frame_length", "960-sample frame length not supported"));
        }
        Ok(Config { sample_rate: SAMPLE_RATES[index], channels, rate: index })
    }
}

// ===================== Tables =====================

struct Tables {
    scale_factors: PrefixCode,
    /// The codes of the codebooks 1 to 11 and the values of their symbols.
    books: Vec<(PrefixCode, Vec<[i8; 4]>)>,
    /// x to the power of 4/3
    powers: Vec<f32>,
    /// The rising halves of the windows, first sine, then KBD.
    long: [Vec<f32>; 2],
    short: [Vec<f32>; 2],
    long_transform: Transform,
    short_transform: Transform,
}

/// The largest absolute value of a line, and what four pulses can add to it.
const LARGEST: usize = 8191 + 4 * 15;

fn tables() -> &'static Tables {
    static TABLES: OnceLock<Tables> = OnceLock::new();
    TABLES.get_or_init(|| Tables {
        scale_factors: PrefixCode::new(SF_HUFF),
        books: BOOKS
            .iter()
            .map(|book| {
                let lowest = if book.is_signed { (book.base / 2) as i8 } else { 0 };
                let values = |symbol: usize| {
                    let digit = |place| (symbol / book.base.pow(place) % book.base) as i8 - lowest;
                    std::array::from_fn(|i| if i < book.dimension { digit((book.dimension - 1 - i) as u32) } else { 0 })
                };
                (PrefixCode::new(book.codes.iter().copied()), (0..book.codes.len()).map(values).collect())
            })
            .collect(),
        powers: (0..=LARGEST).map(|x| (x as f32).powf(4.0 / 3.0)).collect(),
        long: [sine_slope(FRAME), kbd_slope(FRAME, 4.0)],
        short: [sine_slope(WINDOW), kbd_slope(WINDOW, 6.0)],
        long_transform: Transform::new(FRAME),
        short_transform: Transform::new(WINDOW),
    })
}

fn sine_slope(length: usize) -> Vec<f32> {
    (0..length).map(|i| ((PI / (2.0 * length as f32)) * (i as f32 + 0.5)).sin()).collect()
}

fn bessel_i0(x: f32) -> f32 {
    let half = x as f64 / 2.0;
    let (mut sum, mut term) = (1.0f64, 1.0f64);
    for k in 1..=200i64 {
        term *= half * half / (k as f64 * k as f64);
        sum += term;
        if term.abs() < 1e-12 * sum.abs() {
            break;
        }
    }
    sum as f32
}

fn kbd_slope(length: usize, alpha: f32) -> Vec<f32> {
    let kaiser = |i: usize| {
        let t = (2.0 * i as f32) / length as f32 - 1.0;
        bessel_i0(PI * alpha * (1.0 - t * t).max(0.0).sqrt())
    };
    let kaiser: Vec<f32> = (0..=length).map(kaiser).collect();
    let total: f32 = kaiser.iter().sum();
    let mut sum = 0.0f32;
    let slope = |value: &f32| {
        sum += value;
        (sum / total).max(0.0).sqrt()
    };
    kaiser[..length].iter().map(slope).collect()
}

// ===================== Reading a channel =====================

/// The windows of a frame and their scale factor bands.
#[derive(Clone)]
struct Windows {
    /// One long window, one that leads over to short ones, eight short ones,
    /// or one that leads back.
    sequence: u8,
    /// 0: sine, 1: KBD
    shape: usize,
    /// How many windows each group has.
    groups: Vec<usize>,
    /// How many bands are transmitted.
    bands: usize,
    /// The first line of each band, and the end of the last one.
    lines: &'static [u16],
}

impl Windows {
    fn read(bits: &mut BitReader, config: &Config) -> R<Windows> {
        if bits.flag()? {
            return Err(invalid("the reserved bit of the window information is set"));
        }
        let sequence = bits.read(2)? as u8;
        let shape = bits.read(1)? as usize;
        let (mut groups, lines) = (vec![1], if sequence == 2 { SHORT_BANDS } else { LONG_BANDS }[config.rate]);
        let bands;
        if sequence == 2 {
            bands = bits.read(4)? as usize;
            for _ in 1..8 {
                match (bits.flag()?, groups.last_mut()) {
                    (true, Some(last)) => *last += 1,
                    _ => groups.push(1),
                }
            }
        } else {
            bands = bits.read(6)? as usize;
            if bits.flag()? {
                return Err(unsupported("unsupported_prediction", "AAC prediction not supported"));
            }
        }
        if bands >= lines.len() {
            return Err(invalid("more scale factor bands than the sample rate has"));
        }
        Ok(Windows { sequence, shape, groups, bands, lines })
    }

    fn is_short(&self) -> bool {
        self.sequence == 2
    }

    /// The lines of a band within its window.
    fn band(&self, band: usize) -> Range<usize> {
        self.lines[band] as usize..self.lines[band + 1] as usize
    }

    /// The lines of the bands of each group within the frame: the number of the
    /// group and of the band, and the lines for each window of the group.
    fn each(&self, mut then: impl FnMut(usize, usize, Range<usize>) -> R<()>) -> R<()> {
        let mut window = 0;
        for (group, &length) in self.groups.iter().enumerate() {
            for band in 0..self.bands {
                let lines = self.band(band);
                for window in window..window + length {
                    then(group, band, window * WINDOW + lines.start..window * WINDOW + lines.end)?;
                }
            }
            window += length;
        }
        Ok(())
    }
}

/// A filter of TNS.
struct Filter {
    /// The window and the lines that it covers.
    lines: Range<usize>,
    is_downwards: bool,
    /// The prediction coefficients, without the first one, which is 1.
    coefficients: Vec<f32>,
}

/// The data of a channel in a frame.
struct Channel {
    windows: Windows,
    books: [[u8; BANDS]; GROUPS],
    /// The scale factor of a band, the energy of its noise, or the position of
    /// its intensity stereo.
    factors: [[i32; BANDS]; GROUPS],
    lines: [f32; FRAME],
    filters: Vec<Filter>,
}

/// Read which codebook each band uses.
fn read_books(bits: &mut BitReader, windows: &Windows) -> R<[[u8; BANDS]; GROUPS]> {
    let width = if windows.is_short() { 3 } else { 5 };
    let mut books = [[ZERO; BANDS]; GROUPS];
    for books in &mut books[..windows.groups.len()] {
        let mut rest = &mut books[..windows.bands];
        while !rest.is_empty() {
            let book = bits.read(4)? as u8;
            if book == 12 {
                return Err(invalid("reserved codebook value 12"));
            }
            let mut length = 0;
            loop {
                let part = bits.read(width)? as usize;
                length += part;
                if part != (1 << width) - 1 {
                    break;
                }
            }
            let (section, behind) = rest.split_at_mut_checked(length).ok_or_else(|| invalid("section length exceeds max_sfb"))?;
            section.fill(book);
            rest = behind;
        }
    }
    Ok(books)
}

fn read_factors(
    bits: &mut BitReader,
    windows: &Windows,
    books: &[[u8; BANDS]; GROUPS],
    gain: i32,
) -> R<[[i32; BANDS]; GROUPS]> {
    let code = &tables().scale_factors;
    let mut factors = [[0; BANDS]; GROUPS];
    let (mut factor, mut noise, mut position) = (gain, None, 0);
    for (factors, books) in factors.iter_mut().zip(books).take(windows.groups.len()) {
        for (value, &book) in factors.iter_mut().zip(&books[..windows.bands]) {
            *value = match book {
                ZERO => 0,
                NOISE => {
                    // The first one is not a difference.
                    let next = match noise {
                        None => gain - 90 - 256 + bits.read(9)? as i32,
                        Some(noise) => noise + code.read(bits)? as i32 - 60,
                    };
                    *noise.insert(next)
                }
                OUT_OF_PHASE | IN_PHASE => {
                    position += code.read(bits)? as i32 - 60;
                    position
                }
                _ => {
                    factor += code.read(bits)? as i32 - 60;
                    if !(0..256).contains(&factor) {
                        return Err(invalid("scale factor out of range"));
                    }
                    factor
                }
            };
        }
    }
    Ok(factors)
}

/// Read pulses: lines, and what is added to their absolute values.
fn read_pulses(bits: &mut BitReader, windows: &Windows) -> R<Vec<(usize, i32)>> {
    if !bits.flag()? {
        return Ok(Vec::new());
    }
    if windows.is_short() {
        return Err(invalid("pulses in short windows"));
    }
    let count = bits.read(2)? + 1;
    let first = windows.lines.get(bits.read(6)? as usize);
    let mut line = *first.ok_or_else(|| invalid("pulses start behind the last band"))? as usize;
    let mut pulses = Vec::new();
    for _ in 0..count {
        line += bits.read(5)? as usize;
        if line >= FRAME {
            return Err(invalid("a pulse behind the last line"));
        }
        pulses.push((line, bits.read(4)? as i32));
    }
    Ok(pulses)
}

fn read_filters(bits: &mut BitReader, windows: &Windows, config: &Config) -> R<Vec<Filter>> {
    let mut filters = Vec::new();
    if !bits.flag()? {
        return Ok(filters);
    }
    let (count, widths, largest, limit) = match windows.is_short() {
        true => (1, (4, 3), 7, SHORT_TNS_BANDS[config.rate]),
        false => (2, (6, 5), 12, LONG_TNS_BANDS[config.rate]),
    };
    let limit = limit.min(windows.bands);
    for window in 0..windows.groups.iter().sum() {
        let count = bits.read(count)?;
        let resolution = if count > 0 { bits.read(1)? } else { 0 };
        let mut bottom = windows.lines.len() - 1;
        for _ in 0..count {
            let top = bottom;
            bottom = top.saturating_sub(bits.read(widths.0)? as usize);
            let order = bits.read(widths.1)? as usize;
            if order > largest {
                return Err(invalid("TNS filter order too large"));
            }
            if order == 0 {
                continue;
            }
            let is_downwards = bits.flag()?;
            let compressed = bits.read(1)?;
            let values = TNS_COEFFICIENTS[(2 * compressed + resolution) as usize];
            let mut coefficients: Vec<f32> = Vec::with_capacity(order);
            for _ in 0..order {
                let reflection = values[bits.read(3 + resolution - compressed)? as usize];
                let before = coefficients.clone();
                coefficients.iter_mut().zip(before.iter().rev()).for_each(|(c, mirrored)| *c += reflection * mirrored);
                coefficients.push(reflection);
            }
            let line = |band: usize| window * WINDOW + windows.lines[band.min(limit)] as usize;
            filters.push(Filter { lines: line(bottom)..line(top), is_downwards, coefficients });
        }
    }
    Ok(filters)
}

/// Read the lines of a band as integers.
fn read_lines(bits: &mut BitReader, book: usize, lines: &mut [i32]) -> R<()> {
    let (code, values) = &tables().books[book - 1];
    let book = &BOOKS[book - 1];
    for lines in lines.chunks_exact_mut(book.dimension) {
        for (line, &value) in lines.iter_mut().zip(&values[code.read(bits)?]) {
            *line = value as i32;
        }
        if book.is_signed {
            continue;
        }
        for line in lines.iter_mut().filter(|line| **line != 0) {
            if bits.flag()? {
                *line = -*line;
            }
        }
        // Only the last book has this value.
        for line in lines.iter_mut().filter(|line| line.abs() == 16) {
            let mut width = 4;
            while bits.flag()? {
                width += 1;
                if width > 12 {
                    return Err(invalid("escape sequence too long"));
                }
            }
            *line = line.signum() * ((1 << width) + bits.read(width)? as i32);
        }
    }
    Ok(())
}

/// Fill the lines of a band with noise of the given energy.
fn make_noise(lines: &mut [f32], energy: i32, random: &mut u32) {
    let mut sum = 0.0f64;
    for line in lines.iter_mut() {
        *random = random.wrapping_mul(1664525).wrapping_add(1013904223);
        *line = ((*random >> 8) & 0xFFFF) as f32 / 32768.0 - 1.0;
        sum += *line as f64 * *line as f64;
    }
    let gain = if sum > 1e-20 { (2f64.powf(0.5 * energy as f64) / sum).sqrt() as f32 } else { 0.0 };
    lines.iter_mut().for_each(|line| *line *= gain);
}

impl Channel {
    /// Read the data of a channel. `windows` are those of the pair, if both
    /// channels share them.
    fn read(bits: &mut BitReader, config: &Config, windows: Option<Windows>, random: &mut u32) -> R<Channel> {
        let gain = bits.read(8)? as i32;
        let windows = match windows {
            Some(windows) => windows,
            None => Windows::read(bits, config)?,
        };
        let books = read_books(bits, &windows)?;
        let factors = read_factors(bits, &windows, &books, gain)?;
        let pulses = read_pulses(bits, &windows)?;
        let filters = read_filters(bits, &windows, config)?;
        if bits.flag()? {
            return Err(unsupported("unsupported_gain_control", "gain control (SSR) not supported"));
        }

        let mut whole = [0i32; FRAME];
        windows.each(|group, band, lines| match books[group][band] {
            ZERO | NOISE.. => Ok(()),
            book => read_lines(bits, book as usize, &mut whole[lines]),
        })?;
        for (line, more) in pulses {
            whole[line] += if whole[line] > 0 { more } else { -more };
        }

        let mut lines = [0f32; FRAME];
        let powers = &tables().powers;
        let (mut last, mut scale) = ((GROUPS, BANDS), 0.0);
        windows.each(|group, band, range| {
            let factor = factors[group][band];
            match books[group][band] {
                ZERO | OUT_OF_PHASE | IN_PHASE => {}
                NOISE => make_noise(&mut lines[range], factor, random),
                _ => {
                    if last != (group, band) {
                        (last, scale) = ((group, band), 2f32.powf(0.25 * (factor as f32 - 100.0)));
                    }
                    for (line, &whole) in lines[range.clone()].iter_mut().zip(&whole[range]) {
                        if whole != 0 {
                            *line = whole.signum() as f32 * powers[whole.unsigned_abs() as usize] * scale;
                        }
                    }
                }
            }
            Ok(())
        })?;
        Ok(Channel { windows, books, factors, lines, filters })
    }

    /// Intensity codebooks stand for the right channel of a pair with a common
    /// window. In any other channel they have no meaning.
    fn refuse_intensity(&self) -> R<()> {
        match self.books.iter().flatten().any(|book| matches!(*book, OUT_OF_PHASE | IN_PHASE)) {
            true => Err(invalid("intensity codebook outside the right channel of a pair with a common window")),
            false => Ok(()),
        }
    }

    /// Shape the quantization noise in time as the encoder has intended.
    fn filter(&mut self) {
        for filter in &self.filters {
            let lines = &mut self.lines[filter.lines.clone()];
            for n in 0..lines.len() {
                let at = |n: usize| if filter.is_downwards { lines.len() - 1 - n } else { n };
                let mut value = lines[at(n)];
                for (j, coefficient) in (1..=n).zip(&filter.coefficients) {
                    value -= coefficient * lines[at(n - j)];
                }
                let n = at(n);
                lines[n] = value;
            }
        }
    }
}

// ===================== Joint stereo =====================

/// Which bands of a pair are flagged for joint stereo.
enum Mask {
    None,
    /// The flags were transmitted.
    Some(Box<[[bool; BANDS]; GROUPS]>),
    All,
}

impl Mask {
    fn read(bits: &mut BitReader, windows: &Windows) -> R<Mask> {
        Ok(match bits.read(2)? {
            0 => Mask::None,
            1 => {
                let mut mask = Box::new([[false; BANDS]; GROUPS]);
                for flags in &mut mask[..windows.groups.len()] {
                    for flag in &mut flags[..windows.bands] {
                        *flag = bits.flag()?;
                    }
                }
                Mask::Some(mask)
            }
            2 => Mask::All,
            _ => return Err(invalid("reserved value of ms_mask_present")),
        })
    }
}

/// Undo the joint stereo of a pair with common windows (ISO/IEC 14496-3
/// §4.6.8 and §4.6.13): M/S, intensity and noise that both channels share.
fn separate(left: &mut Channel, right: &mut Channel, mask: &Mask) -> R<()> {
    let Channel { windows, books: left_books, factors: left_factors, lines: left, .. } = left;
    let Channel { books: right_books, factors: right_factors, lines: right, .. } = right;
    windows.each(|group, band, lines| {
        let (left_factor, right_factor) = (left_factors[group][band], right_factors[group][band]);
        let is_marked = matches!(mask, Mask::Some(flags) if flags[group][band]);
        let is_flagged = is_marked || matches!(mask, Mask::All);
        // The right channel is a multiple of the left one, or it is M/S.
        let gain = match (left_books[group][band], right_books[group][band]) {
            // Intensity. The mask turns the sign around only if it was
            // transmitted band by band.
            (_, book @ (OUT_OF_PHASE | IN_PHASE)) => {
                let gain = 0.5f32.powf(0.25 * right_factor as f32);
                Some(if (book == OUT_OF_PHASE) != is_marked { -gain } else { gain })
            }
            // Noise in both channels: flagged bands share the random values,
            // each channel keeps its energy.
            (NOISE, NOISE) if is_flagged => Some(2f32.powf(0.25 * (right_factor - left_factor) as f32)),
            // A codebook of 0 stands for a spectrum of zeros, which takes part
            // in M/S like any other: mid alone is the same signal in both
            // channels.
            (0..=12, 0..=12) if is_flagged => None,
            _ => return Ok(()),
        };
        for (left, right) in left[lines.clone()].iter_mut().zip(&mut right[lines]) {
            (*left, *right) = match gain {
                Some(gain) => (*left, *left * gain),
                None => (*left + *right, *left - *right),
            };
        }
        Ok(())
    })
}

// ===================== The filter bank =====================

/// The inverse MDCT for a number of lines that is a power of 2, by means of a
/// Fourier transform of twice that length.
struct Transform {
    lines: usize,
    /// Factors for each line, and for each sample.
    before: Vec<(f64, f64)>,
    after: Vec<(f64, f64)>,
    /// Factors for each step of the Fourier transform, one after the other.
    steps: Vec<(f64, f64)>,
}

/// `count` powers of the number with absolute value 1 and the given angle,
/// from `first` on.
fn turns(first: (f64, f64), angle: f64, count: usize) -> impl Iterator<Item = (f64, f64)> {
    let (step, mut next) = ((angle.cos(), angle.sin()), first);
    (0..count).map(move |_| {
        let (re, im) = next;
        next = (re * step.0 - im * step.1, re * step.1 + im * step.0);
        (re, im)
    })
}

impl Transform {
    fn new(lines: usize) -> Transform {
        use std::f64::consts::PI;
        let (m, start) = (lines as f64, (1.0, 0.0));
        let angle = PI * ((m + 1.0) / 2.0) / m;
        let half = PI * ((m + 1.0) / 2.0) / (2.0 * m);
        let sizes = std::iter::successors(Some(2), |size| Some(size * 2)).take_while(|&size| size <= 2 * lines);
        Transform {
            lines,
            before: turns(start, angle, lines).collect(),
            after: turns((half.cos(), half.sin()), PI / (2.0 * m), 2 * lines).collect(),
            steps: sizes.flat_map(|size| turns(start, 2.0 * PI / size as f64, size / 2)).collect(),
        }
    }

    /// The samples of a window from its lines, scaled so that full scale is 1.
    fn run(&self, lines: &[f32], out: &mut [f32]) {
        let length = 2 * self.lines;
        let shift = usize::BITS - length.trailing_zeros();
        let mut values = vec![(0.0f64, 0.0f64); length];
        for (i, (&line, &(re, im))) in lines.iter().zip(&self.before).enumerate() {
            values[i.reverse_bits() >> shift] = (line as f64 * re, line as f64 * im);
        }
        let mut steps = &self.steps[..];
        let mut half = 1;
        while half < length {
            let (step, rest) = steps.split_at(half);
            steps = rest;
            for block in values.chunks_exact_mut(2 * half) {
                let (low, high) = block.split_at_mut(half);
                for ((low, high), &(re, im)) in low.iter_mut().zip(high).zip(step) {
                    let turned = (high.0 * re - high.1 * im, high.0 * im + high.1 * re);
                    (*low, *high) = ((low.0 + turned.0, low.1 + turned.1), (low.0 - turned.0, low.1 - turned.1));
                }
            }
            half *= 2;
        }
        let scale = (2.0 / length as f64) * (1.0 / 32768.0);
        for ((out, value), &(re, im)) in out.iter_mut().zip(&values).zip(&self.after) {
            *out = (scale * (re * value.0 - im * value.1)) as f32;
        }
    }
}

/// What a channel hands over to the next frame.
struct State {
    /// The shape of the last window.
    shape: usize,
    /// The second half of the last frame.
    overlap: [f32; FRAME],
}

/// Multiply the samples with a slope that rises, or with one that falls.
fn rise(samples: &mut [f32], slope: &[f32]) {
    samples.iter_mut().zip(slope).for_each(|(sample, factor)| *sample *= factor);
}

fn fall(samples: &mut [f32], slope: &[f32]) {
    samples.iter_mut().zip(slope.iter().rev()).for_each(|(sample, factor)| *sample *= factor);
}

/// Where the short slope of a long window lies in its half.
const SLOPE: Range<usize> = (FRAME - WINDOW) / 2..(FRAME + WINDOW) / 2;

impl State {
    /// Return the samples of the frame.
    fn next(&mut self, channel: &Channel, out: &mut Vec<f32>) {
        let tables = tables();
        let Windows { sequence, shape, .. } = channel.windows;
        let mut samples = [0.0f32; 2 * FRAME];
        if sequence == 2 {
            for (i, lines) in channel.lines.chunks_exact(WINDOW).enumerate() {
                let mut window = [0.0; 2 * WINDOW];
                tables.short_transform.run(lines, &mut window);
                let (first, second) = window.split_at_mut(WINDOW);
                // The first window follows on the preceding frame.
                rise(first, &tables.short[if i == 0 { self.shape } else { shape }]);
                fall(second, &tables.short[shape]);
                let place = SLOPE.start + i * WINDOW;
                samples[place..][..2 * WINDOW].iter_mut().zip(&window).for_each(|(sample, value)| *sample += value);
            }
        } else {
            tables.long_transform.run(&channel.lines, &mut samples);
            let (first, second) = samples.split_at_mut(FRAME);
            if sequence == 3 {
                first[..SLOPE.start].fill(0.0);
                rise(&mut first[SLOPE], &tables.short[self.shape]);
            } else {
                rise(first, &tables.long[self.shape]);
            }
            if sequence == 1 {
                fall(&mut second[SLOPE], &tables.short[shape]);
                second[SLOPE.end..].fill(0.0);
            } else {
                fall(second, &tables.long[shape]);
            }
        }
        out.extend(samples.iter().zip(&self.overlap).map(|(sample, before)| sample + before));
        self.overlap.copy_from_slice(&samples[FRAME..]);
        self.shape = shape;
    }
}

// ===================== The decoder =====================

pub struct Decoder {
    config: Config,
    channels: Vec<State>,
}

/// The start of the random values of each channel. They depend on the frame
/// alone, so that the same frame always sounds the same.
fn seeds(unit: &[u8]) -> [u32; 2] {
    let hash = unit.iter().fold(0xCBF2_9CE4_8422_2325u64, |hash, &byte| (hash ^ byte as u64).wrapping_mul(0x100_0000_01B3));
    let hash = (hash ^ hash >> 33).wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    let hash = (hash ^ hash >> 33).wrapping_mul(0xC4CE_B9FE_1A85_EC53);
    let hash = hash ^ hash >> 33;
    [hash as u32, (hash >> 32) as u32]
}

fn skip_data_stream(bits: &mut BitReader) -> R<()> {
    bits.skip(4)?;
    let is_aligned = bits.flag()?;
    let mut count = bits.read(8)?;
    if count == 255 {
        count += bits.read(8)?;
    }
    if is_aligned {
        bits.skip(bits.position().next_multiple_of(8) - bits.position())?;
    }
    bits.skip(8 * count as usize)
}

fn skip_fill(bits: &mut BitReader) -> R<()> {
    let mut count = bits.read(4)? as usize;
    if count == 15 {
        count = 14 + bits.read(8)? as usize;
    }
    if count > 0 && matches!(bits.peek(4), 13 | 14) {
        let message = "SBR extension in fill element (HE-AAC) is not supported";
        return Err(unsupported("unsupported_extension", message));
    }
    bits.skip(8 * count)
}

impl Decoder {
    pub fn new(config: Config) -> Decoder {
        let state = || State { shape: 0, overlap: [0.0; FRAME] };
        Decoder { config, channels: (0..config.channels).map(|_| state()).collect() }
    }

    /// Decode an access unit. Adds [`FRAME`] samples to each channel of `out`.
    pub fn decode(&mut self, unit: &[u8], out: &mut [Vec<f32>]) -> R<()> {
        let config = self.config;
        let mut bits = BitReader::new(unit);
        let mut random = seeds(unit);
        let mut done = 0;
        while bits.remaining() >= 3 {
            let element = bits.read(3)?;
            match element {
                0 | 1 => {
                    bits.skip(4)?;
                    let count = element as usize + 1;
                    if done + count > config.channels {
                        return Err(invalid("too many channel elements"));
                    }
                    let mut channels = Vec::with_capacity(count);
                    let common = match element == 1 && bits.flag()? {
                        true => {
                            let windows = Windows::read(&mut bits, &config)?;
                            let mask = Mask::read(&mut bits, &windows)?;
                            Some((windows, mask))
                        }
                        false => None,
                    };
                    for random in &mut random[done..done + count] {
                        let windows = common.as_ref().map(|(windows, _)| windows.clone());
                        channels.push(Channel::read(&mut bits, &config, windows, random)?);
                    }
                    channels[0].refuse_intensity()?;
                    match (&common, &mut channels[..]) {
                        (Some((_, mask)), [left, right]) => separate(left, right, mask)?,
                        (_, channels) => channels.iter().try_for_each(Channel::refuse_intensity)?,
                    }
                    let places = self.channels[done..].iter_mut().zip(&mut out[done..]);
                    for (channel, (state, out)) in channels.iter_mut().zip(places) {
                        channel.filter();
                        state.next(channel, out);
                        if !out[out.len() - FRAME..].iter().all(|sample| sample.is_finite()) {
                            return Err(invalid("the values are too large to be calculated"));
                        }
                    }
                    done += count;
                }
                2 => return Err(unsupported("unsupported_element", "CCE (coupling channel element) is not supported")),
                3 => return Err(unsupported("unsupported_element", "LFE channel element is not supported")),
                4 => skip_data_stream(&mut bits)?,
                5 => return Err(unsupported("unsupported_element", "PCE (program config element) is not supported")),
                6 => skip_fill(&mut bits)?,
                _ => break,
            }
        }
        match done == config.channels {
            true => Ok(()),
            false => Err(invalid("channel count mismatch")),
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::bits::tests::{is_complete, pack};

    type Bits = Vec<(u32, u32)>;

    const RATE: usize = 4;
    const MONO: Config = Config { sample_rate: 44100, channels: 1, rate: RATE };
    const STEREO: Config = Config { channels: 2, ..MONO };

    /// Decode units one after the other.
    fn decode(config: Config, units: &[Bits]) -> R<Vec<Vec<f32>>> {
        let (mut decoder, mut out) = (Decoder::new(config), vec![Vec::new(); config.channels]);
        units.iter().try_for_each(|unit| decoder.decode(&pack(unit), &mut out))?;
        Ok(out)
    }

    fn error_of(config: Config, unit: Bits) -> String {
        decode(config, &[unit]).err().map(|error| error.code).unwrap_or_default()
    }

    /// The bits of pairs of values in the codebook 9.
    fn pairs(values: &[i32]) -> Bits {
        let pair = |pair: &[i32]| {
            let (code, length) = BOOKS[8].codes[(13 * pair[0].abs() + pair[1].abs()) as usize];
            let signs = pair.iter().filter(|value| **value != 0).map(|value| ((*value < 0) as u32, 1));
            std::iter::once((code, length as u32)).chain(signs).collect::<Bits>()
        };
        values.chunks(2).flat_map(pair).collect()
    }

    /// The beginning of an element with one channel.
    const SINGLE: [(u32, u32); 3] = [(0, 3), (0, 4), (160, 8)];
    const END: (u32, u32) = (7, 3);

    /// Window information with one band: a long window, or eight short ones,
    /// each in a group of its own.
    fn windows(sequence: u32, shape: u32) -> Bits {
        let rest = if sequence == 2 { [(1, 4), (0, 7)] } else { [(1, 6), (0, 1)] };
        [vec![(0, 1), (sequence, 2), (shape, 1)], rest.to_vec()].concat()
    }

    /// A long window with four lines and pulses from the first band on: how far
    /// each one is behind the one before, and its height.
    fn long(sequence: u32, shape: u32, lines: [i32; 4], pulses: &[(u32, u32)]) -> Bits {
        let mut unit = [SINGLE.to_vec(), windows(sequence, shape), vec![(9, 4), (1, 5), (0, 1)]].concat();
        unit.push((!pulses.is_empty() as u32, 1));
        if let Some(more) = pulses.len().checked_sub(1) {
            unit.extend([(more as u32, 2), (0, 6)]);
            unit.extend(pulses.iter().flat_map(|&(distance, height)| [(distance, 5), (height, 4)]));
        }
        [unit, vec![(0, 2)], pairs(&lines), vec![END]].concat()
    }

    /// Eight short windows, each with its lines and the resolution of a filter
    /// of the first order with the largest coefficient.
    fn short(shape: u32, windows_: [([i32; 4], Option<u32>); 8]) -> Bits {
        let mut unit = [SINGLE.to_vec(), windows(2, shape)].concat();
        unit.extend([[(9, 4), (1, 3)]; 8].concat());
        unit.extend([(0, 1); 8]);
        unit.extend([(0, 1), (1, 1)]);
        for (_, filter) in windows_ {
            match filter {
                None => unit.push((0, 1)),
                // The whole window, upwards, not compressed.
                Some(resolution) => {
                    unit.extend([(1, 1), (resolution, 1), (14, 4), (1, 3), (0, 1), (0, 1)]);
                    unit.push(((4 << resolution) - 1, 3 + resolution));
                }
            }
        }
        unit.push((0, 1));
        unit.extend(windows_.iter().flat_map(|(lines, _)| pairs(lines)));
        unit.push(END);
        unit
    }

    /// The configuration of 44.1 kHz with one channel, and a frame for it. The
    /// frames with different numbers below 169 sound different.
    pub const MONO_44: [u8; 2] = [0x12, 0x08];
    pub fn frame(number: usize) -> Vec<u8> {
        pack(&long(0, 0, [number as i32 % 13, 12 - number as i32 / 13 % 13, -7, 5], &[]))
    }

    #[test]
    fn the_codes_leave_no_gaps() {
        assert!(is_complete(&SF_HUFF));
        for (i, book) in BOOKS.iter().enumerate() {
            assert!(is_complete(book.codes), "{}", i + 1);
            assert_eq!(book.codes.len(), book.base.pow(book.dimension as u32), "{}", i + 1);
        }
    }

    #[test]
    fn a_pulse_leads_away_from_zero() {
        // The same values, once with pulses and once without. A line that is 0
        // becomes negative.
        let pulses = long(0, 0, [2, -3, 0, 1], &[(0, 3), (1, 2), (1, 1), (0, 4)]);
        let plain = decode(MONO, &[long(0, 0, [5, -5, -5, 1], &[])]).unwrap();
        assert!(plain[0].iter().any(|&sample| sample > 0.001));
        assert_eq!(decode(MONO, &[pulses]).unwrap(), plain);
        // The lines behind the last band stay 0.
        let behind = long(0, 0, [5, -5, -5, 1], &[(4, 3), (31, 15)]);
        assert_eq!(decode(MONO, &[behind]).unwrap(), plain);
    }

    #[test]
    fn short_windows_rise_as_the_preceding_frame_falls() {
        let first = [([5, 3, -2, 1], None), ([0; 4], None), ([0; 4], None), ([0; 4], None), ([0; 4], None), ([0; 4], None), ([0; 4], None), ([0; 4], None)];
        let frames = |before: u32, shape: u32| {
            let samples = decode(MONO, &[long(1, before, [0; 4], &[]), short(shape, first)]).unwrap();
            samples[0][FRAME..].to_vec()
        };
        // The first window lies from 448 to 704. Its first half depends on the
        // shape of the frame before, its second half on its own.
        for before in [0, 1] {
            let (sine, kbd) = (frames(before, 0), frames(before, 1));
            assert_eq!(sine[..576], kbd[..576]);
            assert_ne!(sine[576..704], kbd[576..704]);
        }
        assert_ne!(frames(0, 0)[448..576], frames(1, 0)[448..576]);
        assert_eq!(frames(0, 0)[576..], frames(1, 0)[576..]);
    }

    #[test]
    fn each_window_has_its_own_resolution_of_filters() {
        let frame = |last| {
            let mut windows = [([5, 3, -2, 1], Some(0)); 8];
            windows[7] = ([0; 4], Some(last));
            decode(MONO, &[short(0, windows)]).unwrap()
        };
        assert_eq!(frame(0), frame(1));
        // The two resolutions do not mean the same.
        let all = |resolution| decode(MONO, &[short(0, [([5, 3, -2, 1], Some(resolution)); 8])]).unwrap();
        assert_ne!(all(0), all(1));
    }

    #[test]
    fn other_elements_are_passed_over() {
        let audio = long(0, 0, [5, -5, 4, 1], &[]);
        let plain = decode(MONO, &[audio.clone()]).unwrap();
        // Data of 300 bytes, which begin at a whole byte, behind an empty fill
        // element. Then fill elements of 1, 14 and 20 bytes.
        let head = vec![(6, 3), (0, 4), (4, 3), (0, 4), (1, 1), (255, 8), (45, 8), (1, 1)];
        let data = [head, vec![(0xA5, 8); 300]].concat();
        let fill = |count: u32| match count {
            0..15 => [vec![(6, 3), (count, 4)], vec![(0, 8); count as usize]].concat(),
            _ => [vec![(6, 3), (15, 4), (count - 14, 8)], vec![(0, 8); count as usize]].concat(),
        };
        assert_eq!(decode(MONO, &[[data.clone(), audio.clone()].concat()]).unwrap(), plain);
        for count in [1, 14, 20] {
            assert_eq!(decode(MONO, &[[fill(count), audio.clone()].concat()]).unwrap(), plain, "{count}");
        }
        assert_eq!(decode(MONO, &[[vec![(6, 3), (15, 4), (0, 8)], vec![(0, 8); 14], audio].concat()]).unwrap(), plain);
        let sbr = [vec![(6, 3), (1, 4), (13, 4), (0, 4)], long(0, 0, [0; 4], &[])].concat();
        assert_eq!(error_of(MONO, sbr), "unsupported_extension");
    }

    #[test]
    fn noise_depends_on_the_frame_alone() {
        // One band of noise in a long window.
        let noise = |energy: u32| {
            let band = vec![(13, 4), (1, 5), (energy, 9), (0, 3), END];
            [SINGLE.to_vec(), windows(0, 0), band].concat()
        };
        let silence = long(0, 0, [0; 4], &[]);
        let alone = decode(MONO, &[noise(300), silence.clone()]).unwrap();
        let later = decode(MONO, &[noise(310), silence.clone(), noise(300), silence]).unwrap();
        assert!(alone[0].iter().any(|&sample| sample.abs() > 0.001));
        assert_eq!(later[0][2 * FRAME..], alone[0]);
        // Four steps of the energy double the amplitude, but the values are others.
        let louder = decode(MONO, &[noise(304)]).unwrap();
        assert!(louder[0].iter().zip(&alone[0]).any(|(a, b)| (a - 2.0 * b).abs() > 1e-4));
    }

    #[test]
    fn what_cannot_be_is_refused() {
        let unit = |parts: &[&[(u32, u32)]]| [&SINGLE[..], &parts.concat(), &[END]].concat();
        let is = |code: &str, parts: &[&[(u32, u32)]]| assert_eq!(error_of(MONO, unit(parts)), code, "{parts:?}");
        let band = |book| [(book, 4), (1, 5)];
        // The reserved bit, more bands than there are, the reserved codebook, a
        // section behind the last band.
        is("invalid_bitstream", &[&[(1, 1), (0, 2), (0, 1), (0, 6), (0, 1), (0, 3)]]);
        is("", &[&[(0, 1), (0, 2), (0, 1), (49, 6), (0, 1), (0, 4), (31, 5), (18, 5), (0, 3)]]);
        is("invalid_bitstream", &[&[(0, 1), (0, 2), (0, 1), (50, 6), (0, 1), (0, 4), (31, 5), (19, 5), (0, 3)]]);
        is("invalid_bitstream", &[&windows(0, 0), &band(12), &[(0, 4)]]);
        is("invalid_bitstream", &[&windows(0, 0), &[(0, 4), (2, 5), (0, 3)]]);
        // Scale factors: 160 and 60 more than that.
        let (code, length) = SF_HUFF[120];
        is("invalid_bitstream", &[&[(0, 1), (0, 2), (0, 1), (2, 6), (0, 1), (9, 4), (2, 5)], &[(code, length as u32); 2], &[(0, 3)]]);
        // Pulses in short windows, behind the last band and behind the last line.
        is("invalid_bitstream", &[&windows(2, 0), &[[(0, 4), (1, 3)]; 8].concat(), &[(1, 1), (0, 2), (0, 6), (0, 9), (0, 2)]]);
        is("", &[&windows(0, 0), &band(0), &[(1, 1), (0, 2), (48, 6), (31, 5), (0, 4), (0, 2)]]);
        is("invalid_bitstream", &[&windows(0, 0), &band(0), &[(1, 1), (0, 2), (49, 6), (0, 5), (0, 4), (0, 2)]]);
        is("invalid_bitstream", &[&windows(0, 0), &band(0), &[(1, 1), (0, 2), (50, 6), (0, 5), (0, 4), (0, 2)]]);
        is("invalid_bitstream", &[&windows(0, 0), &band(0), &[(1, 1), (3, 2), (48, 6), (31, 5), (0, 4), (31, 5), (0, 4), (31, 5), (0, 4), (31, 5), (0, 4), (0, 2)]]);
        // An escape value of 14 bits.
        let (code, length) = BOOKS[10].codes[17 * 16];
        is("", &[&windows(0, 0), &band(11), &[(0, 1), (0, 3), (code, length as u32), (0, 1), (0b1_1111_1110, 9), (4095, 12)], &pairs11(0)]);
        is("invalid_bitstream", &[&windows(0, 0), &band(11), &[(0, 1), (0, 3), (code, length as u32), (0, 1), (0b11_1111_1110, 10), (4095, 13)], &pairs11(0)]);
        // A filter of a too high order, gain control and prediction.
        is("invalid_bitstream", &[&windows(0, 0), &band(0), &[(0, 1), (1, 1), (1, 2), (0, 1), (1, 6), (13, 5), (0, 1), (0, 1)], &[(0, 3); 13], &[(0, 1)]]);
        is("unsupported_gain_control", &[&windows(0, 0), &band(0), &[(1, 3)]]);
        is("unsupported_prediction", &[&[(0, 1), (0, 2), (0, 1), (1, 6), (1, 1)], &band(0), &[(0, 3)]]);
        // Noise that no sound can have: 12 bands, each 60 steps above the last.
        let (code, length) = SF_HUFF[120];
        let noise = [&[(0, 1), (0, 2), (0, 1), (12, 6), (0, 1), (13, 4), (12, 5), (511, 9)], &[(code, length as u32); 11][..], &[(0, 3)]].concat();
        is("invalid_bitstream", &[&noise]);
        // Two channels where there is one, and the other way around.
        assert_eq!(error_of(STEREO, long(0, 0, [0; 4], &[])), "invalid_bitstream");
        let audio = long(0, 0, [0; 4], &[]);
        assert_eq!(error_of(MONO, [&audio[..audio.len() - 1], &audio].concat()), "invalid_bitstream");
        assert_eq!(error_of(MONO, vec![(0, 3), (0, 4)]), "truncated");
    }

    /// A pair of values that are equal, in the last codebook.
    fn pairs11(value: usize) -> Bits {
        let (code, length) = BOOKS[10].codes[17 * value + value];
        vec![(code, length as u32)]
    }

    #[test]
    fn misplaced_intensity_and_the_reserved_mask_are_errors() {
        // A long window with one band in one section of the given codebook,
        // the first Huffman code (delta 0) as its scale factor or intensity
        // position, and no pulse, TNS or gain control data.
        let bands = |book| [(book, 4), (1, 5), (0, 1), (0, 3)];
        let mono = |book| [&SINGLE[..], &windows(0, 0), &bands(book), &[END]].concat();
        assert_eq!(error_of(MONO, mono(15)), "invalid_bitstream");
        assert_eq!(error_of(MONO, mono(14)), "invalid_bitstream");

        let pair = |mask, left: &[(u32, u32)], right: &[(u32, u32)]| {
            let head = [&[(1, 3), (0, 4), (1, 1)][..], &windows(0, 0), &[(mask, 2)]].concat();
            [&head[..], &[(160, 8)], left, &[(160, 8)], right, &[END]].concat()
        };
        assert_eq!(error_of(STEREO, pair(0, &bands(14), &bands(15))), "invalid_bitstream");
        assert_eq!(error_of(STEREO, pair(3, &bands(15), &bands(15))), "invalid_bitstream");
        // In the right channel of a pair with a common window it is allowed.
        // A codebook of 0 has no scale factor.
        let silence = [(0, 4), (1, 5), (0, 3)];
        assert_eq!(error_of(STEREO, pair(0, &silence, &bands(15))), "");
        assert_eq!(error_of(STEREO, pair(3, &silence, &bands(15))), "invalid_bitstream");
    }

    /// A channel with the given codebook, scale factor and value of all lines
    /// per window group and band. The bands are those of short windows with 16
    /// kHz, of which the first ones have four lines.
    fn channel(groups: &[usize], bands: &[&[(u8, i32, f32)]]) -> Channel {
        let sequence = if groups.len() > 1 { 2 } else { 0 };
        let count = bands[0].len();
        let windows = Windows { sequence, shape: 0, groups: groups.to_vec(), bands: count, lines: SHORT_BANDS[8] };
        let mut channel = Channel {
            windows: windows.clone(),
            books: [[ZERO; BANDS]; GROUPS],
            factors: [[0; BANDS]; GROUPS],
            lines: [0.0; FRAME],
            filters: Vec::new(),
        };
        windows
            .each(|group, band, lines| {
                assert_eq!(lines.len(), 4);
                let (book, factor, value) = bands[group][band];
                (channel.books[group][band], channel.factors[group][band]) = (book, factor);
                channel.lines[lines].fill(value);
                Ok(())
            })
            .unwrap();
        channel
    }

    fn flags(rows: &[&[bool]]) -> Mask {
        let mut mask = Box::new([[false; BANDS]; GROUPS]);
        rows.iter().zip(mask.iter_mut()).for_each(|(row, mask)| mask[..row.len()].copy_from_slice(row));
        Mask::Some(mask)
    }

    /// The values of the bands in the long window after joint stereo.
    fn joint(left: &[(u8, i32, f32)], right: &[(u8, i32, f32)], mask: &Mask) -> Vec<(f32, f32)> {
        let (mut l, mut r) = (channel(&[1], &[left]), channel(&[1], &[right]));
        separate(&mut l, &mut r, mask).unwrap();
        let bands = left.len();
        assert!(l.lines[bands * 4..].iter().chain(&r.lines[bands * 4..]).all(|&x| x == 0.0));
        (0..bands)
            .map(|b| {
                let (l, r) = (&l.lines[b * 4..b * 4 + 4], &r.lines[b * 4..b * 4 + 4]);
                assert!(l.iter().all(|x| x == &l[0]) && r.iter().all(|x| x == &r[0]));
                (l[0], r[0])
            })
            .collect()
    }

    #[test]
    fn a_band_without_side_or_mid_is_still_ms_coded() {
        // Mid alone, side alone, both, and mid in a band that is not flagged.
        let mid = [(5, 100, 0.25), (0, 0, 0.0), (11, 100, 0.25), (5, 100, 0.25)];
        let side = [(0, 0, 0.0), (5, 100, 0.25), (1, 100, 0.5), (0, 0, 0.0)];
        let both = [(0.25, 0.25), (0.25, -0.25), (0.75, -0.25)];
        assert_eq!(joint(&mid, &side, &flags(&[&[true, true, true, false]])), [&both[..], &[(0.25, 0.0)]].concat());
        assert_eq!(joint(&mid, &side, &Mask::All), [&both[..], &[(0.25, 0.25)]].concat());
        assert_eq!(joint(&mid, &side, &Mask::None)[0], (0.25, 0.0));
    }

    #[test]
    fn intensity_is_a_multiple_of_the_left_channel() {
        // Four steps of the intensity position halve the right channel.
        let left = [(5, 100, 0.5), (5, 100, 0.5), (13, 40, 0.5), (0, 0, 0.0)];
        let right = [(15, 4, 0.0), (14, -4, 0.0), (15, 0, 0.0), (14, 0, 0.0)];
        let plain = [(0.5, 0.25), (0.5, -1.0), (0.5, 0.5), (0.0, 0.0)];
        assert_eq!(joint(&left, &right, &Mask::None), plain);
        assert_eq!(joint(&left, &right, &flags(&[&[false; 4]])), plain);
        // Only a mask that was transmitted band by band turns the sign around.
        assert_eq!(joint(&left, &right, &Mask::All), plain);
        assert_eq!(joint(&left, &right, &flags(&[&[true; 4]])), plain.map(|(l, r)| (l, -r)));
    }

    #[test]
    fn flagged_noise_is_the_same_in_both_channels() {
        // Noise in both channels, in the left one only, in the right one only.
        let left = [(13, 40, 0.5), (13, 40, 0.5), (5, 100, 0.5)];
        let right = [(13, 44, 0.125), (5, 100, 0.125), (13, 44, 0.125)];
        let own = [(0.5, 0.125); 3];
        assert_eq!(joint(&left, &right, &Mask::None), own);
        assert_eq!(joint(&left, &right, &flags(&[&[false; 3]])), own);
        // The energy of the right channel stays: four steps double the amplitude.
        assert_eq!(joint(&left, &right, &flags(&[&[true; 3]])), [(0.5, 1.0), own[1], own[2]]);
        assert_eq!(joint(&left, &right, &Mask::All), [(0.5, 1.0), own[1], own[2]]);
    }

    #[test]
    fn joint_stereo_follows_the_window_groups() {
        let groups = [3, 5];
        let mut l = channel(&groups, &[&[(5, 100, 0.25), (5, 100, 0.25)], &[(5, 100, 0.5), (5, 100, 0.5)]]);
        let mut r = channel(&groups, &[&[(0, 0, 0.0), (15, 4, 0.0)], &[(5, 100, 0.125), (14, 0, 0.0)]]);
        separate(&mut l, &mut r, &flags(&[&[true, false], &[false, false]])).unwrap();
        for w in 0..8 {
            let at = |channel: &Channel, i: usize| channel.lines[w * WINDOW + i];
            let expected = if w < 3 { [(0.25, 0.25), (0.25, 0.125)] } else { [(0.5, 0.125), (0.5, -0.5)] };
            assert_eq!([(at(&l, 0), at(&r, 0)), (at(&l, 7), at(&r, 7))], expected, "window {w}");
            assert_eq!((at(&l, 8), at(&r, 8)), (0.0, 0.0), "window {w}");
        }
    }
}
