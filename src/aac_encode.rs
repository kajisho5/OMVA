//! AAC-LC encoder for one and two channels. Specification: docs/encode-spec.md,
//! part 2.
//!
//! It shares the tables, the windows and the transform with the decoder, and
//! hands every frame that it writes to it. So what is said about the sound is
//! said about what every decoder plays.
//!
//! All decisions are made with operations whose result IEEE 754 fixes, in a fixed
//! order, so that every system writes the same bytes.

use super::{tables, Channel, Config, Decoder, Tables, FRAME, LONG_BANDS, SHORT_BANDS, SLOPE, WINDOW, ZERO};
use super::{BOOKS, SAMPLE_RATES, SF_HUFF};
use crate::bits::BitWriter;
use crate::math::{exp2, log10};
use crate::{unsupported, PErr, R};
use std::ops::Range;
use std::sync::OnceLock;

/// How many samples a decoder plays before the first one of the sound.
pub const PRIMING: usize = FRAME;

/// The most bits that a channel of a frame can have.
const MOST_BITS: i64 = 6144;
/// The fewest bits that the bit rate has to allow for a channel of a frame. The
/// frame of a silent channel needs about half of them.
const FEWEST_BITS: i64 = 100;

/// The largest value of a line.
const LARGEST: f32 = 8191.0;

// ---- Settings ----

/// What is asked of the encoder. `Settings::new` checks it.
#[derive(Clone, Copy)]
pub struct Request {
    pub sample_rate: u32,
    pub channels: usize,
    /// Bits per second on average, of all channels together.
    pub bit_rate: u32,
}

/// Settings that the encoder can carry out.
#[derive(Clone, Copy)]
pub struct Settings {
    config: Config,
    bit_rate: u32,
}

impl Settings {
    pub fn new(request: Request) -> R<Settings> {
        let Request { sample_rate, channels, bit_rate } = request;
        let Some(rate) = SAMPLE_RATES.iter().position(|&known| known == sample_rate) else {
            return Err(unsupported("unsupported_sample_rate", &format!("AAC has no sample rate of {sample_rate} Hz")));
        };
        if !matches!(channels, 1 | 2) {
            let message = format!("only 1 or 2 channels can be encoded, not {channels}");
            return Err(unsupported("unsupported_channel_config", &message));
        }
        let settings = Settings { config: Config { sample_rate, channels, rate }, bit_rate };
        let limits = [FEWEST_BITS, MOST_BITS].map(|bits| bits * channels as i64 * sample_rate as i64 / FRAME as i64);
        if !(limits[0]..=limits[1]).contains(&(bit_rate as i64)) {
            let message = format!(
                "{bit_rate} bits per second are outside {} to {}, which {channels} channels at {sample_rate} Hz can have",
                limits[0], limits[1]
            );
            return Err(PErr::new("invalid_argument", "invalid_request", message));
        }
        Ok(settings)
    }

    /// The AudioSpecificConfig.
    pub fn config(&self) -> Vec<u8> {
        let mut bits = BitWriter::default();
        bits.put(2, 5); // AAC-LC
        bits.put(self.config.rate as u32, 4);
        bits.put(self.config.channels as u32, 4);
        bits.put(0, 3); // 1024 samples, no other coder underneath, no extension
        bits.finish()
    }

    /// The bits of a frame on average.
    fn mean(&self) -> i64 {
        self.bit_rate as i64 * FRAME as i64 / self.config.sample_rate as i64
    }

    /// Up to which frequency the sound is encoded, in Hz. With few bits, the
    /// upper octave is worth less than the noise that it causes below.
    fn bandwidth(&self) -> f64 {
        const POINTS: [(f64, f64); 5] = [(0.0, 4500.0), (16.0, 8500.0), (32.0, 14000.0), (64.0, 20000.0), (96.0, 24000.0)];
        let kilobits = self.bit_rate as f64 / self.config.channels as f64 / 1000.0;
        let between = |pair: &[(f64, f64)]| {
            let ((a, low), (b, high)) = (pair[0], pair[1]);
            (kilobits < b).then(|| low + (high - low) * (kilobits - a) / (b - a))
        };
        POINTS.windows(2).find_map(between).unwrap_or(f64::INFINITY)
    }
}

// ---- What the ear does not hear ----

/// The frequency in Bark, by the formula of Traunmüller (1990).
fn bark(frequency: f64) -> f64 {
    26.81 * frequency / (1960.0 + frequency) - 0.53
}

/// 10 to the power of x / 10.
fn power(decibels: f64) -> f64 {
    crate::math::from_decibels(2.0 * decibels)
}

/// The quietest tone that can be heard, in decibels of sound pressure, by the
/// formula of Terhardt (1979). `frequency` is in kHz.
fn quiet(frequency: f64) -> f64 {
    let f = frequency.max(0.02);
    let log2 = |x: f64| log10(x) / std::f64::consts::LOG10_2;
    let dip = (f - 3.3) * (f - 3.3);
    3.64 * exp2(-0.8 * log2(f)) - 6.5 * exp2(-0.6 * std::f64::consts::LOG2_E * dip) + 0.001 * f * f * f * f
}

/// The sound pressure that full scale is taken for, in decibels. It is more than
/// anybody listens to, since what is quiet here may be made louder later.
const FULL_SCALE: f64 = 150.0;
/// What is louder than this many decibels below full scale is never taken for
/// inaudible, whatever its frequency.
const LOUD: f64 = -70.0;

/// What is known about the bands of a window, whatever sound it holds.
struct Model {
    /// How many bands are encoded.
    bands: usize,
    /// The energy in each band that cannot be heard in silence.
    quiet: Vec<f64>,
    /// How much the energy in the second band masks in the first one.
    spread: Vec<Vec<f64>>,
    /// What the thresholds are multiplied with. The ear divides the frequencies
    /// into critical bands, one Bark wide each. The low ones have few lines, so
    /// that it takes few bits to keep their noise far below the threshold.
    weight: Vec<f64>,
}

impl Model {
    fn new(settings: &Settings, lines: &[u16], count: usize) -> Model {
        let width = settings.config.sample_rate as f64 / 2.0 / count as f64;
        let bandwidth = settings.bandwidth();
        let bands = lines.windows(2).filter(|band| band[0] as f64 * width < bandwidth).count();
        let middle = |band: usize| (lines[band] + lines[band + 1]) as f64 / 2.0 * width;
        // A sine of full scale has this energy in the lines around it.
        let full = (32768.0 * count as f64) * (32768.0 * count as f64);
        let quiet = |band: usize| {
            let steps = (lines[band]..lines[band + 1]).map(|line| quiet((line as f64 + 0.5) * width / 1000.0));
            full * power((steps.fold(f64::INFINITY, f64::min) - FULL_SCALE).min(LOUD))
        };
        let spread = |band: usize| {
            let from = |other: usize| {
                let distance = bark(middle(band)) - bark(middle(other));
                power(if distance > 0.0 { -10.0 * distance } else { 30.0 * distance })
            };
            let row: Vec<f64> = (0..bands).map(from).collect();
            let sum: f64 = row.iter().sum();
            row.into_iter().map(|share| share / sum).collect()
        };
        let weight = |band: usize| {
            let [start, end] = [lines[band], lines[band + 1]].map(|line| line as f64 * width);
            // The part of a frame that a Bark has here.
            let part = (end - start) / (bark(end) - bark(start)) / (settings.config.sample_rate as f64 / 2.0);
            power(8.0 * log10(25.0 * part))
        };
        let of_all = |value: &dyn Fn(usize) -> f64| (0..bands).map(value).collect();
        Model { bands, quiet: of_all(&quiet), spread: (0..bands).map(spread).collect(), weight: of_all(&weight) }
    }
}

// ---- The lines of a frame ----

/// Which windows a frame has, and how its lines follow each other in the
/// stream: band by band, and in each band window by window of the group.
#[derive(Clone, PartialEq)]
struct Layout {
    sequence: u8,
    /// The first line of each band within a window.
    first: &'static [u16],
    /// How many windows each group has.
    groups: Vec<usize>,
    /// How many bands each group has, and the lines of all bands.
    bands: usize,
    lines: Vec<Range<usize>>,
}

impl Layout {
    fn new(sequence: u8, groups: Vec<usize>, first: &'static [u16], bands: usize) -> Layout {
        let mut end = 0;
        let mut lines = Vec::with_capacity(groups.len() * bands);
        for windows in &groups {
            for band in first[..=bands].windows(2) {
                let start = end;
                end += windows * (band[1] - band[0]) as usize;
                lines.push(start..end);
            }
        }
        Layout { sequence, first, groups, bands, lines }
    }

    fn is_short(&self) -> bool {
        self.sequence == 2
    }

    /// Where the lines lie in the frame, in the order of the stream.
    fn places(&self) -> impl Iterator<Item = Range<usize>> + '_ {
        let bands = &self.first[..=self.bands];
        let groups = self.groups.iter().scan(0, |end, windows| {
            *end += windows;
            Some(*end - windows..*end)
        });
        groups.flat_map(move |windows| {
            bands.windows(2).flat_map(move |band| {
                let [start, end] = [band[0] as usize, band[1] as usize];
                windows.clone().map(move |window| window * WINDOW + start..window * WINDOW + end)
            })
        })
    }

    /// The lines of a frame in the order of the stream.
    fn ordered(&self, lines: &[f32; FRAME]) -> Vec<f32> {
        let mut out = Vec::with_capacity(FRAME);
        self.places().for_each(|place| out.extend_from_slice(&lines[place]));
        out
    }
}

/// The lines of a channel, and what the choice of the scale factors needs.
struct Spectrum {
    lines: Vec<f32>,
    /// The magnitudes to the power of 3/4.
    roots: Vec<f32>,
    /// By band: the energy, the noise that cannot be heard, the largest of the
    /// roots, and the sum of the square roots of the magnitudes.
    energy: Vec<f64>,
    threshold: Vec<f64>,
    largest: Vec<f32>,
    form: Vec<f64>,
}

/// The sum over the values of a band, in four columns, so that the compiler can
/// calculate them at once.
#[inline(always)]
fn sum(count: usize, value: impl Fn(usize) -> [f32; 4]) -> f64 {
    let mut sums = [0.0f32; 4];
    for four in 0..count / 4 {
        let values = value(four);
        for (sum, value) in sums.iter_mut().zip(values) {
            *sum += value;
        }
    }
    sums.iter().map(|&sum| sum as f64).sum()
}

fn energy(lines: &[f32]) -> f64 {
    let fours = lines.as_chunks::<4>().0;
    sum(lines.len(), |i| fours[i].map(|line| line * line))
}

impl Spectrum {
    fn new(lines: Vec<f32>, layout: &Layout) -> Spectrum {
        let energy = layout.lines.iter().map(|band| energy(&lines[band.clone()])).collect();
        Spectrum { lines, roots: Vec::new(), energy, threshold: Vec::new(), largest: Vec::new(), form: Vec::new() }
    }

    /// The noise in each band that the sound itself hides.
    fn mask(&mut self, layout: &Layout, model: &Model) {
        self.threshold.clear();
        for (group, &windows) in layout.groups.iter().enumerate() {
            let place = group * layout.bands;
            let energy = &self.energy[place..place + layout.bands];
            let maskers: Vec<f64> = energy
                .iter()
                .zip(&layout.lines[place..])
                .map(|(energy, band)| energy * power(-necessary(&self.lines[band.clone()], *energy)))
                .collect();
            for ((spread, quiet), weight) in model.spread.iter().zip(&model.quiet).zip(&model.weight) {
                let masked: f64 = spread.iter().zip(&maskers).map(|(share, masker)| share * masker).sum();
                self.threshold.push(masked.max(quiet * windows as f64) * weight);
            }
        }
    }

    /// Prepares the choice of the scale factors.
    fn measure(&mut self, layout: &Layout) {
        let squares: Vec<f32> = self.lines.iter().map(|line| line.abs().sqrt()).collect();
        self.roots = squares.iter().map(|root| root * root.sqrt()).collect();
        self.largest = layout.lines.iter().map(|band| self.roots[band.clone()].iter().fold(0.0, |a: f32, &b| a.max(b))).collect();
        self.form = layout.lines.iter().map(|band| sum(band.len(), |i| squares[band.clone()].as_chunks::<4>().0[i])).collect();
    }
}

/// How many decibels noise has to stay below the sound that masks it. Tones mask
/// less than noise does. What is a tone is told by how unequal the lines are.
fn necessary(lines: &[f32], energy: f64) -> f64 {
    if energy <= 0.0 {
        return 0.0;
    }
    let mean = energy / lines.len() as f64;
    // The product of eight squares at a time, relative to the mean.
    let mut logarithms = 0.0;
    for lines in lines.chunks(8) {
        logarithms += log10(lines.iter().map(|&line| (line as f64 * line as f64 / mean).max(1e-12)).product());
    }
    let flatness = 10.0 * logarithms / lines.len() as f64;
    // The lines of noise have a flatness of -5.5 dB.
    let tone = ((-5.5 - flatness) / 20.0).clamp(0.0, 1.0);
    16.0 + 8.0 * tone
}

// ---- Scale factors ----

/// The size of a step, and what a root is multiplied with, by scale factor.
fn steps() -> &'static [(f32, f32); 256] {
    static STEPS: OnceLock<[(f32, f32); 256]> = OnceLock::new();
    STEPS.get_or_init(|| {
        std::array::from_fn(|factor| {
            let quarters = factor as f64 - 100.0;
            (exp2(0.25 * quarters) as f32, exp2(-0.1875 * quarters) as f32)
        })
    })
}

/// Rounds the roots of a band to values. Less than a half is added, since small
/// values are more frequent than large ones.
#[inline(always)]
fn quantise(roots: &[f32], factor: usize, values: &mut [i16]) {
    let scale = steps()[factor].1;
    for (value, root) in values.iter_mut().zip(roots) {
        *value = (root * scale + 0.35) as i16;
    }
}

/// The energy of the error that the values of a band have.
#[inline(always)]
fn noise(lines: &[f32], values: &[i16], factor: usize, powers: &[f32]) -> f64 {
    let step = steps()[factor].0;
    let (lines, values) = (lines.as_chunks::<4>().0, values.as_chunks::<4>().0);
    sum(4 * lines.len(), |i| {
        std::array::from_fn(|k| {
            let error = lines[i][k].abs() - powers[values[i][k] as usize & 8191] * step;
            error * error
        })
    })
}

/// How the thresholds are changed to reach a number of bits.
#[derive(Clone, Copy)]
struct Demand {
    /// 0: the thresholds as they are. Below, each unit halves them. Above, their
    /// fourth roots all grow by the same amount, this many times their mean. So
    /// quiet bands lose more, relative to their threshold, than loud ones.
    ease: f64,
    /// Whether every band that can be heard keeps some of its lines.
    keeps_bands: bool,
}

/// The values of a channel.
struct Values {
    /// By band. Without meaning if all values of the band are 0.
    factors: Vec<u8>,
    /// Magnitudes.
    values: Vec<i16>,
    is_zero: Vec<bool>,
}

impl Spectrum {
    fn fourth_roots(&self) -> (Vec<f64>, f64) {
        let roots: Vec<f64> = self.threshold.iter().map(|threshold| threshold.sqrt().sqrt()).collect();
        let heard = || roots.iter().zip(self.energy.iter().zip(&self.threshold)).filter(|(_, (energy, threshold))| energy > threshold);
        let mean = heard().map(|(root, _)| root).sum::<f64>() / heard().count().max(1) as f64;
        (roots, mean)
    }

    /// The coarsest values whose noise stays within the thresholds.
    fn values(&self, layout: &Layout, demand: Demand, (roots, mean): &(Vec<f64>, f64), tables: &Tables) -> Values {
        let bands = layout.lines.len();
        let mut out = Values { factors: vec![0; bands], values: vec![0; self.lines.len()], is_zero: vec![true; bands] };
        for (band, range) in layout.lines.iter().enumerate() {
            let (energy, threshold) = (self.energy[band], self.threshold[band]);
            let mut allowed = if demand.ease <= 0.0 {
                threshold * exp2(demand.ease)
            } else {
                let root = roots[band] + demand.ease * mean;
                root * root * root * root
            };
            if demand.keeps_bands && energy > threshold {
                allowed = allowed.min(0.8 * energy);
            }
            if energy <= allowed || energy < 1e-9 {
                continue;
            }
            let is_in_reach = |factor: usize| self.largest[band] * steps()[factor].1 < LARGEST;
            // The mean error of a line x is about 4/27 · step^1.5 · √|x|.
            let start = 100.0 + 8.0 / 3.0 * log10(6.75 * allowed / self.form[band]) / std::f64::consts::LOG10_2;
            let mut factor = (start as i32).clamp(0, 255) as usize;
            while factor < 255 && !is_in_reach(factor) {
                factor += 1;
            }
            let (lines, roots, values) = (&self.lines[range.clone()], &self.roots[range.clone()], &mut out.values[range.clone()]);
            let mut fits = |factor: usize| {
                quantise(roots, factor, values);
                noise(lines, values, factor, &tables.powers) <= allowed
            };
            if fits(factor) {
                while factor < 255 && fits(factor + 1) {
                    factor += 1;
                }
            } else {
                while factor > 0 && is_in_reach(factor - 1) {
                    factor -= 1;
                    if fits(factor) {
                        break;
                    }
                }
            }
            quantise(roots, factor, values);
            out.factors[band] = factor as u8;
            out.is_zero[band] = values.iter().all(|&value| value == 0);
        }
        // Neighbours can be at most 60 apart. A step that is 2^15 times finer than
        // another one of the same frame is finer than anything that can be heard.
        let coarsest = out.factors.iter().zip(&out.is_zero).filter(|(_, is_zero)| !**is_zero).map(|(factor, _)| *factor).max();
        let least = coarsest.unwrap_or(0).saturating_sub(60);
        for (band, range) in layout.lines.iter().enumerate() {
            if !out.is_zero[band] && out.factors[band] < least {
                out.factors[band] = least;
                quantise(&self.roots[range.clone()], least as usize, &mut out.values[range.clone()]);
                out.is_zero[band] = out.values[range.clone()].iter().all(|&value| value == 0);
            }
        }
        out
    }
}

// ---- Codebooks ----

/// How many bits a symbol of each codebook takes, with the signs.
fn lengths() -> &'static [Vec<u8>; 11] {
    static LENGTHS: OnceLock<[Vec<u8>; 11]> = OnceLock::new();
    LENGTHS.get_or_init(|| {
        std::array::from_fn(|book| {
            let book = &BOOKS[book];
            let signs = |symbol: usize| (0..book.dimension as u32).filter(|&k| symbol / book.base.pow(k) % book.base != 0).count() as u8;
            let length = |symbol: usize| book.codes[symbol].1 + if book.is_signed { 0 } else { signs(symbol) };
            (0..book.codes.len()).map(length).collect()
        })
    })
}

/// How many bits the escape sequence of a value takes.
fn escape(value: i16) -> u32 {
    if value < 16 { 0 } else { 2 * value.ilog2() - 3 }
}

/// How many bits the values of a band take in each codebook. `None` stands for a
/// codebook that does not have them.
fn costs(lines: &[f32], values: &[i16]) -> [Option<u32>; 12] {
    let largest = values.iter().fold(0, |a, &b| a.max(b));
    let lengths = lengths();
    let mut costs = [None; 12];
    if largest == 0 {
        costs[ZERO as usize] = Some(0);
    }
    let sign = |i: usize| if lines[i] < 0.0 { -values[i] } else { values[i] } as i32;
    let pairs = values.as_chunks::<2>().0;
    // Two codebooks at a time that have the same symbols.
    let mut both = |first: usize, count: usize, symbol: &dyn Fn(usize) -> i32| {
        let [a, b] = [&lengths[first - 1], &lengths[first]];
        let mut sums = [0; 2];
        for symbol in (0..count).map(|i| symbol(i) as usize) {
            sums[0] += a[symbol] as u32;
            sums[1] += b[symbol] as u32;
        }
        [costs[first], costs[first + 1]] = sums.map(Some);
    };
    let four = |i: usize, value: &dyn Fn(usize) -> i32| (4 * i..4 * i + 4).fold(0, |symbol, i| 3 * symbol + value(i));
    if largest <= 1 {
        both(1, values.len() / 4, &|i| four(i, &|i| sign(i) + 1));
    }
    if largest <= 2 {
        both(3, values.len() / 4, &|i| four(i, &|i| values[i] as i32));
    }
    if largest <= 4 {
        both(5, pairs.len(), &|i| 9 * (sign(2 * i) + 4) + sign(2 * i + 1) + 4);
    }
    if largest <= 7 {
        both(7, pairs.len(), &|i| 8 * pairs[i][0] as i32 + pairs[i][1] as i32);
    }
    if largest <= 12 {
        both(9, pairs.len(), &|i| 13 * pairs[i][0] as i32 + pairs[i][1] as i32);
    }
    let last = |&[a, b]: &[i16; 2]| {
        lengths[10][17 * a.min(16) as usize + b.min(16) as usize] as u32 + escape(a) + escape(b)
    };
    costs[11] = Some(pairs.iter().map(last).sum());
    costs
}

/// Bands in a row that share a codebook.
struct Section {
    book: u8,
    bands: usize,
}

impl Section {
    /// How many bits the beginning of a section takes.
    fn bits(&self, width: u32) -> u32 {
        4 + width * (self.bands as u32 / ((1 << width) - 1) + 1)
    }
}

/// Divides the bands of a group into sections so that they take the fewest bits:
/// for each band and each codebook, the cheapest way to get there. Returns the
/// bits of the sections and of their lines, without the scale factors.
fn divide(costs: &[[Option<u32>; 12]], width: u32) -> (Vec<Section>, u32) {
    const FAR: u32 = u32::MAX / 2;
    let start = 4 + width;
    let mut totals = [FAR; 12];
    // Whether the section begins at this band, and with which codebook the bands
    // before it end.
    let mut from: Vec<[Option<u8>; 12]> = Vec::with_capacity(costs.len());
    let mut before = (0, ZERO);
    for costs in costs {
        let mut came = [None; 12];
        for (book, cost) in costs.iter().enumerate() {
            let Some(mut cost) = *cost else {
                totals[book] = FAR;
                continue;
            };
            // A band without values has a scale factor in other books than the
            // first one. It takes a bit, since it is that of the band before.
            if costs[ZERO as usize].is_some() && book != ZERO as usize {
                cost += 1;
            }
            if before.0 + start < totals[book] {
                totals[book] = before.0 + start;
                came[book] = Some(before.1);
            }
            totals[book] += cost;
        }
        from.push(came);
        before = (0..12).map(|book| (totals[book], book as u8)).min().unwrap_or(before);
    }
    let (mut sections, mut book, mut length) = (Vec::new(), before.1, 0);
    for came in from.iter().rev() {
        length += 1;
        if let Some(earlier) = came[book as usize] {
            sections.push(Section { book, bands: length });
            (book, length) = (earlier, 0);
        }
    }
    sections.reverse();
    let longer: u32 = sections.iter().map(|section| section.bits(width) - start).sum();
    (sections, before.0 + longer)
}

// ---- Frames ----

/// A channel as it is written.
struct Coded {
    values: Values,
    /// The sections of each group.
    sections: Vec<Vec<Section>>,
}

/// The data of a frame before it is written.
struct Frame {
    channels: Vec<Coded>,
    /// How many bands of each group are written.
    bands: usize,
    /// Whether bands hold middle and side: 0 none, 1 some, 2 all.
    mask: u32,
    bits: i64,
}

/// The scale factors in the order of the stream, each as the difference from the
/// one before. The first one belongs to the global gain. Bands without values
/// that have a scale factor all the same repeat the one before.
fn differences<'a>(coded: &'a Coded, layout: &'a Layout) -> (u8, impl Iterator<Item = usize> + 'a) {
    let first = coded.values.is_zero.iter().position(|is_zero| !is_zero);
    let gain = first.map_or(100, |band| coded.values.factors[band]);
    let mut last = gain as i32;
    let bands = coded.sections.iter().enumerate().flat_map(move |(group, sections)| {
        let mut band = group * layout.bands;
        sections.iter().flat_map(move |section| {
            band += section.bands;
            (band - section.bands..band).filter(|_| section.book != ZERO)
        })
    });
    let difference = move |band: usize| {
        let factor = if coded.values.is_zero[band] { last } else { coded.values.factors[band] as i32 };
        let difference = factor - last + 60;
        last = factor;
        difference as usize
    };
    (gain, bands.map(difference))
}

/// Everything of a frame that does not depend on how many bits it gets.
struct Prepared {
    layout: Layout,
    spectra: Vec<Spectrum>,
    roots: Vec<(Vec<f64>, f64)>,
    /// Which bands hold the middle and the side instead of left and right.
    is_middle: Vec<bool>,
}

impl Prepared {
    fn frame(&self, demand: Demand) -> Frame {
        let (layout, tables) = (&self.layout, tables());
        let values = self.spectra.iter().zip(&self.roots).map(|(spectrum, roots)| spectrum.values(layout, demand, roots, tables));
        let values: Vec<Values> = values.collect();
        // Behind the last band that has a value, nothing is written.
        let used = |values: &Values| {
            let bands = values.is_zero.iter().enumerate().filter(|(_, is_zero)| !**is_zero);
            bands.map(|(band, _)| band % layout.bands + 1).max().unwrap_or(0)
        };
        let bands = values.iter().map(used).max().unwrap_or(0);
        let mask = self.mask(&values);
        let width = if layout.is_short() { 3 } else { 5 };
        // The beginning of the element, the windows and the end of the frame.
        let mut bits = 3 + 4 + if layout.is_short() { 15 } else { 11 } + 3;
        if self.spectra.len() == 2 {
            bits += 1 + 2 + if mask == 1 { layout.groups.len() * bands } else { 0 } as i64;
        }
        let mut channels = Vec::new();
        for (values, spectrum) in values.into_iter().zip(&self.spectra) {
            let mut coded = Coded { values, sections: Vec::new() };
            for group in 0..layout.groups.len() {
                let lines = &layout.lines[group * layout.bands..][..bands];
                let costs: Vec<_> =
                    lines.iter().map(|band| costs(&spectrum.lines[band.clone()], &coded.values.values[band.clone()])).collect();
                let (sections, needed) = divide(&costs, width);
                bits += needed as i64;
                // Counted there with a bit for each band without values, and again below.
                let repeated = sections.iter().scan(0, |at, section| {
                    *at += section.bands;
                    Some((*at - section.bands..*at).filter(|&band| section.book != ZERO && costs[band][0].is_some()).count())
                });
                bits -= repeated.sum::<usize>() as i64;
                coded.sections.push(sections);
            }
            bits += 8 + 3; // the global gain, no pulses, no filters, no gain control
            bits += differences(&coded, layout).1.map(|difference| SF_HUFF[difference].1 as i64).sum::<i64>();
            channels.push(coded);
        }
        Frame { channels, bands, mask, bits }
    }

    /// 0: no band holds middle and side, 1: some, 2: all. Bands without values
    /// can count as either.
    fn mask(&self, values: &[Values]) -> u32 {
        let has_values = |band: usize| values.iter().any(|values| !values.is_zero[band]);
        let holds = |what: bool| (0..self.is_middle.len()).any(|band| self.is_middle[band] == what && has_values(band));
        match (holds(true), holds(false)) {
            (false, _) => 0,
            (true, true) => 1,
            (true, false) => 2,
        }
    }

    /// The lines of each channel that the frame stands for.
    fn meant(&self, frame: &Frame) -> Vec<[f32; FRAME]> {
        let (layout, powers) = (&self.layout, &tables().powers);
        let of_channel = |(coded, spectrum): (&Coded, &Spectrum)| {
            let mut lines = vec![0.0f32; spectrum.lines.len()];
            for (band, range) in layout.lines.iter().enumerate() {
                let step = steps()[coded.values.factors[band] as usize].0;
                for i in range.clone() {
                    let size = powers[coded.values.values[i] as usize] * step;
                    lines[i] = if spectrum.lines[i] < 0.0 { -size } else { size };
                }
            }
            lines
        };
        let mut channels: Vec<Vec<f32>> = frame.channels.iter().zip(&self.spectra).map(of_channel).collect();
        if let [left, right] = &mut channels[..] {
            for (range, _) in layout.lines.iter().zip(&self.is_middle).filter(|(_, is_middle)| **is_middle) {
                for (left, right) in left[range.clone()].iter_mut().zip(&mut right[range.clone()]) {
                    (*left, *right) = (*left + *right, *left - *right);
                }
            }
        }
        let placed = |lines: Vec<f32>| {
            let (mut out, mut rest) = ([0.0; FRAME], &lines[..]);
            for place in layout.places() {
                let (these, behind) = rest.split_at(place.len());
                out[place].copy_from_slice(these);
                rest = behind;
            }
            out
        };
        channels.into_iter().map(placed).collect()
    }

    fn write(&self, frame: &Frame) -> Vec<u8> {
        let layout = &self.layout;
        let mut bits = BitWriter::default();
        let windows = |bits: &mut BitWriter| {
            bits.put(0, 1);
            bits.put(layout.sequence as u32, 2);
            bits.put(0, 1); // sine
            if layout.is_short() {
                bits.put(frame.bands as u32, 4);
                // Whether a window belongs to the group of the one before.
                for (group, &windows) in layout.groups.iter().enumerate() {
                    (0..windows).skip((group == 0) as usize).for_each(|window| bits.flag(window > 0));
                }
            } else {
                bits.put(frame.bands as u32, 6);
                bits.flag(false); // no prediction
            }
        };
        let is_pair = self.spectra.len() == 2;
        bits.put(is_pair as u32, 3); // a single channel, or a pair
        bits.put(0, 4);
        if is_pair {
            bits.flag(true); // The channels share their windows.
            windows(&mut bits);
            bits.put(frame.mask, 2);
            if frame.mask == 1 {
                for group in self.is_middle.chunks(layout.bands) {
                    group[..frame.bands].iter().for_each(|&is_middle| bits.flag(is_middle));
                }
            }
        }
        for (coded, spectrum) in frame.channels.iter().zip(&self.spectra) {
            let (gain, differences) = differences(coded, layout);
            bits.put(gain as u32, 8);
            if !is_pair {
                windows(&mut bits);
            }
            let width = if layout.is_short() { 3 } else { 5 };
            for section in coded.sections.iter().flatten() {
                bits.put(section.book as u32, 4);
                let most = (1 << width) - 1;
                (0..section.bands / most).for_each(|_| bits.put(most as u32, width));
                bits.put((section.bands % most) as u32, width);
            }
            for difference in differences {
                let (code, length) = SF_HUFF[difference];
                bits.put(code, length as u32);
            }
            bits.put(0, 3); // no pulses, no filters, no gain control
            for (group, sections) in coded.sections.iter().enumerate() {
                let mut band = group * layout.bands;
                for section in sections {
                    let lines = layout.lines[band].start..layout.lines[band + section.bands - 1].end;
                    band += section.bands;
                    write_lines(&mut bits, section.book, &spectrum.lines[lines.clone()], &coded.values.values[lines]);
                }
            }
        }
        bits.put(7, 3); // the end
        debug_assert_eq!(bits.position() as i64, frame.bits);
        bits.finish()
    }
}

fn write_lines(bits: &mut BitWriter, book: u8, lines: &[f32], values: &[i16]) {
    if book == ZERO {
        return;
    }
    let book = &BOOKS[book as usize - 1];
    let lowest = (book.base / 2) as i32;
    for (lines, values) in lines.chunks_exact(book.dimension).zip(values.chunks_exact(book.dimension)) {
        let digit = |(line, &value): (&f32, &i16)| match (book.is_signed, *line < 0.0) {
            (true, true) => lowest - value as i32,
            (true, false) => lowest + value as i32,
            _ => (value as i32).min(book.base as i32 - 1),
        };
        let symbol = lines.iter().zip(values).map(digit).fold(0, |symbol, digit| symbol * book.base + digit as usize);
        let (code, length) = book.codes[symbol];
        bits.put(code, length as u32);
        if book.is_signed {
            continue;
        }
        for (line, _) in lines.iter().zip(values).filter(|(_, value)| **value != 0) {
            bits.flag(*line < 0.0);
        }
        if book.base == 17 {
            for &value in values.iter().filter(|value| **value >= 16) {
                let width = value.ilog2();
                bits.put((1 << (width - 3)) - 2, width - 3);
                bits.put(value as u32 - (1 << width), width);
            }
        }
    }
}

// ---- Encoder ----

/// How many samples are looked at to find an attack.
const CHUNK: usize = 128;
/// A chunk is an attack if it is this many times louder than those before.
const ATTACK: f32 = 5.0;

/// What is known of the sound of a channel that is not encoded yet.
struct Input {
    /// From the first sample of the next window on.
    samples: Vec<f32>,
    /// For each chunk of them its energy without the low frequencies, and
    /// whether it is an attack.
    chunks: Vec<(f32, bool)>,
    /// The last sample, and the decaying mean of the energies.
    last: f32,
    mean: f32,
}

impl Input {
    fn measure(&mut self) {
        let done = self.chunks.len() * CHUNK;
        for chunk in self.samples[done..].chunks_exact(CHUNK) {
            let mut energy = 0.0;
            for &sample in chunk {
                let difference = sample - self.last;
                energy += difference * difference;
                self.last = sample;
            }
            // Below -60 dB of full scale, nobody hears what comes before it.
            let is_attack = energy > ATTACK * self.mean && energy > 1e-6 * CHUNK as f32;
            self.mean = 0.7 * self.mean + 0.3 * energy;
            self.chunks.push((energy, is_attack));
        }
    }
}

/// An encoded frame.
pub struct Encoded {
    /// The access unit.
    pub data: Vec<u8>,
    /// The samples that a decoder plays for it, by channel.
    pub played: Vec<Vec<f32>>,
}

pub struct Encoder {
    settings: Settings,
    /// For long and for short windows.
    models: [Model; 2],
    inputs: Vec<Input>,
    /// How many samples of the sound there were, and how many frames.
    samples: u64,
    frames: u64,
    /// The windows of the frame before, and its thresholds by channel.
    before: Option<(Layout, Vec<Vec<f64>>)>,
    /// How many bits the frames before have saved.
    saved: i64,
    ease: f64,
    decoder: Decoder,
}

/// How far the windows of the frame that is encoded next reach, and the part of
/// the one behind it that decides about its windows.
const REACHED: usize = 2 * FRAME + FRAME / 2;

impl Encoder {
    pub fn new(settings: &Settings) -> Encoder {
        let Config { rate, channels, .. } = settings.config;
        let input = || Input { samples: vec![0.0; PRIMING], chunks: Vec::new(), last: 0.0, mean: 0.0 };
        Encoder {
            settings: *settings,
            models: [Model::new(settings, LONG_BANDS[rate], FRAME), Model::new(settings, SHORT_BANDS[rate], WINDOW)],
            inputs: (0..channels).map(|_| input()).collect(),
            samples: 0,
            frames: 0,
            before: None,
            saved: settings.reserve(),
            ease: 0.0,
            decoder: Decoder::new(settings.config),
        }
    }

    /// Takes samples of all channels, as many of each, and returns the frames
    /// that are complete. Full scale is 1.
    pub fn push(&mut self, samples: &[&[f32]]) -> R<Vec<Encoded>> {
        let count = samples.first().map_or(0, |samples| samples.len());
        if samples.len() != self.inputs.len() || samples.iter().any(|samples| samples.len() != count) {
            let message = format!("{} channels with equally many samples are expected", self.inputs.len());
            return Err(PErr::new("invalid_argument", "invalid_request", message));
        }
        // What lies far beyond full scale, or is no number, cannot be written.
        if samples.iter().any(|samples| !samples.iter().all(|sample| sample.abs() <= 8.0)) {
            return Err(PErr::new("invalid_argument", "invalid_request", "a sample is beyond 8 times full scale"));
        }
        self.samples += count as u64;
        self.inputs.iter_mut().zip(samples).for_each(|(input, samples)| input.samples.extend_from_slice(samples));
        self.complete()
    }

    /// The frames that are left. The last one ends at the end of the sound or
    /// behind it.
    pub fn finish(mut self) -> R<Vec<Encoded>> {
        if self.samples == 0 {
            return Ok(Vec::new());
        }
        let count = self.samples.div_ceil(FRAME as u64) + 1 - self.frames;
        let needed = (count as usize - 1) * FRAME + REACHED;
        self.inputs.iter_mut().for_each(|input| input.samples.resize(needed.max(input.samples.len()), 0.0));
        let mut frames = self.complete()?;
        frames.truncate(count as usize);
        Ok(frames)
    }

    fn complete(&mut self) -> R<Vec<Encoded>> {
        self.inputs.iter_mut().for_each(Input::measure);
        let mut frames = Vec::new();
        let mut at = 0;
        while self.inputs[0].samples.len() - at >= REACHED {
            frames.push(self.frame(at)?);
            at += FRAME;
        }
        for input in &mut self.inputs {
            input.samples.drain(..at);
            input.chunks.drain(..at / CHUNK);
        }
        self.frames += frames.len() as u64;
        Ok(frames)
    }

    /// The windows of the frame that begins at a sample of the inputs.
    fn layout(&self, at: usize) -> Layout {
        // The eight short windows of a frame each have a chunk in their middle.
        let first = at / CHUNK + (SLOPE.start + WINDOW / 2) / CHUNK;
        let has_attack = |first: usize| self.inputs.iter().any(|input| input.chunks[first..first + 8].iter().any(|chunk| chunk.1));
        let before = self.before.as_ref().map_or(0, |(layout, _)| layout.sequence);
        // A long window cannot lead from short ones to short ones. Behind a start
        // window there is always an attack, which is why it was chosen.
        let sequence = match (matches!(before, 1 | 2), has_attack(first), has_attack(first + 8)) {
            (_, true, _) | (true, _, true) => 2,
            (true, ..) => 3,
            (_, _, true) => 1,
            _ => 0,
        };
        let rate = self.settings.config.rate;
        if sequence != 2 {
            return Layout::new(sequence, vec![1], LONG_BANDS[rate], self.models[0].bands);
        }
        // Windows that are about equally loud share their scale factors.
        let mut groups: Vec<usize> = Vec::new();
        let mut mean = 0.0;
        for window in 0..8 {
            let energy = self.inputs.iter().map(|input| input.chunks[first + window].0).sum::<f32>();
            match groups.last_mut() {
                Some(last) if energy <= 4.0 * mean && mean <= 4.0 * energy => {
                    mean = (mean * *last as f32 + energy) / (*last + 1) as f32;
                    *last += 1;
                }
                _ => {
                    groups.push(1);
                    mean = energy;
                }
            }
        }
        Layout::new(sequence, groups, SHORT_BANDS[rate], self.models[1].bands)
    }

    /// The lines of a channel.
    fn lines(&self, input: &Input, at: usize, sequence: u8) -> [f32; FRAME] {
        let tables = tables();
        let samples = &input.samples[at..at + 2 * FRAME];
        let mut lines = [0.0; FRAME];
        if sequence == 2 {
            for (window, lines) in lines.chunks_exact_mut(WINDOW).enumerate() {
                let mut part: [f32; 2 * WINDOW] = std::array::from_fn(|i| samples[SLOPE.start + window * WINDOW + i]);
                let (first, second) = part.split_at_mut(WINDOW);
                super::rise(first, &tables.short[0]);
                super::fall(second, &tables.short[0]);
                tables.short_transform.forward(&part, lines);
            }
            return lines;
        }
        let mut whole: [f32; 2 * FRAME] = std::array::from_fn(|i| samples[i]);
        let (first, second) = whole.split_at_mut(FRAME);
        if sequence == 3 {
            first[..SLOPE.start].fill(0.0);
            super::rise(&mut first[SLOPE], &tables.short[0]);
        } else {
            super::rise(first, &tables.long[0]);
        }
        if sequence == 1 {
            super::fall(&mut second[SLOPE], &tables.short[0]);
            second[SLOPE.end..].fill(0.0);
        } else {
            super::fall(second, &tables.long[0]);
        }
        tables.long_transform.forward(&whole, &mut lines);
        lines
    }

    fn frame(&mut self, at: usize) -> R<Encoded> {
        let layout = self.layout(at);
        let model = &self.models[layout.is_short() as usize];
        let mut spectra: Vec<Spectrum> = Vec::new();
        for input in &self.inputs {
            let lines = self.lines(input, at, layout.sequence);
            let mut spectrum = Spectrum::new(layout.ordered(&lines), &layout);
            spectrum.mask(&layout, model);
            spectra.push(spectrum);
        }
        // Noise that begins suddenly is heard before the sound that hides it.
        let thresholds: Vec<Vec<f64>> = spectra.iter().map(|spectrum| spectrum.threshold.clone()).collect();
        if let Some((_, before)) = self.before.as_ref().filter(|(before, _)| !before.is_short() && !layout.is_short()) {
            for (spectrum, before) in spectra.iter_mut().zip(before) {
                for (threshold, before) in spectrum.threshold.iter_mut().zip(before) {
                    *threshold = threshold.min(2.0 * before).max(0.01 * *threshold);
                }
            }
        }
        let is_middle = match &mut spectra[..] {
            [left, right] => join(left, right, &layout),
            _ => Vec::new(),
        };
        spectra.iter_mut().for_each(|spectrum| spectrum.measure(&layout));
        let roots = spectra.iter().map(Spectrum::fourth_roots).collect();
        let prepared = Prepared { layout, spectra, roots, is_middle };
        let frame = self.fit(&prepared);
        self.saved = (self.saved + self.settings.mean() - (frame.bits + 7) / 8 * 8).min(self.settings.reserve());

        let data = prepared.write(&frame);
        let channels = self.read_again(&data, &prepared.meant(&frame))?;
        let mut played = vec![Vec::with_capacity(FRAME); self.inputs.len()];
        self.decoder.play(channels, &mut played)?;
        self.before = Some((prepared.layout, thresholds));
        Ok(Encoded { data, played })
    }

    /// Reads what was written. The work fails here rather than return a frame
    /// that a decoder understands in another way, or that is too large for it.
    fn read_again(&self, data: &[u8], meant: &[[f32; FRAME]]) -> R<Vec<Channel>> {
        let channels = Decoder::read(self.settings.config, data)?;
        let is_meant = channels.iter().map(|channel| &channel.lines).eq(meant);
        if !is_meant || data.len() as i64 * 8 > MOST_BITS * self.inputs.len() as i64 {
            let message = "the encoder has written a frame of sound that does not say what it should";
            return Err(PErr::new("verification_failed", "mismatch", message));
        }
        Ok(channels)
    }

    /// The frame with the least noise that has as many bits as it may have.
    fn fit(&mut self, prepared: &Prepared) -> Frame {
        let channels = self.inputs.len() as i64;
        let mean = self.settings.mean();
        // An attack may use up what was saved. Other frames leave most of it.
        let share = if prepared.layout.is_short() { 0.8 } else { 0.3 };
        let most = (mean + (self.saved.max(0) as f64 * share) as i64).min(MOST_BITS * channels) - 7;
        // What cannot be saved any more is spent.
        let least = (mean + self.saved - self.settings.reserve()).min(most) - 7;
        let frame = |ease: f64, keeps_bands: bool| prepared.frame(Demand { ease, keeps_bands });
        let fits = |frame: &Frame| frame.bits <= most;

        let whole = frame(0.0, true);
        if (least..=most).contains(&whole.bits) || whole.channels.iter().all(|coded| !coded.values.is_zero.contains(&false)) {
            self.ease = 0.0;
            return whole;
        }
        // `fine` has too many bits, `coarse` has not.
        let is_finer = whole.bits < least;
        let aim = if is_finer { least } else { most };
        let (limits, mut found) = if is_finer { ([-24.0, 0.0], Some(whole)) } else { ([0.0, 48.0], None) };
        let [mut fine, mut coarse] = limits;
        for keeps_bands in [true, false] {
            // The frame before is the best guess.
            let mut next = if self.ease > fine && self.ease < coarse { self.ease } else { (fine + coarse) / 2.0 };
            let mut width = 0.5;
            let mut bounds = [false; 2];
            for _ in 0..12 {
                let tried = frame(next, keeps_bands);
                let is_close = tried.bits <= aim && tried.bits >= aim - aim / 40;
                if tried.bits <= aim {
                    (coarse, bounds[1]) = (next, true);
                    found = Some(tried);
                } else {
                    (fine, bounds[0]) = (next, true);
                }
                if is_close || coarse - fine < 0.02 {
                    break;
                }
                next = match bounds {
                    [true, true] => (fine + coarse) / 2.0,
                    [true, false] => (next + width).min((next + coarse) / 2.0).max(fine),
                    _ => (next - width).max((next + fine) / 2.0),
                };
                width *= 3.0;
            }
            if found.as_ref().is_some_and(fits) {
                break;
            }
            [fine, coarse] = [0.0, 48.0];
        }
        self.ease = coarse;
        // Without any line, a frame has fewer bits than every bit rate allows.
        found.filter(fits).unwrap_or_else(|| frame(1e6, false))
    }
}

impl Settings {
    /// How many bits can be saved for later at most: what a decoder has to be
    /// able to hold, less the frame that it decodes.
    fn reserve(&self) -> i64 {
        MOST_BITS * self.config.channels as i64 - self.mean()
    }
}

/// Replaces left and right by the middle and the side in each band in which they
/// take fewer bits. Returns where.
fn join(left: &mut Spectrum, right: &mut Spectrum, layout: &Layout) -> Vec<bool> {
    // About how many bits a band takes: half a bit for each line and each
    // doubling of its energy over the noise.
    let bits = |energy: f64, threshold: f64| log10(1.0 + energy / threshold);
    let each = |(band, lines): (usize, &Range<usize>)| {
        let (a, b) = (&mut left.lines[lines.clone()], &mut right.lines[lines.clone()]);
        let sums: Vec<f32> = a.iter().zip(&*b).map(|(a, b)| 0.5 * (a + b)).collect();
        let differences: Vec<f32> = a.iter().zip(&*b).map(|(a, b)| 0.5 * (a - b)).collect();
        let energies = [energy(&sums), energy(&differences)];
        // The noise of both is heard on both sides. If one of them can be left
        // out, its noise is no more than it held, and the other one gets the rest.
        let both = left.threshold[band].min(right.threshold[band]);
        let [side, middle] = energies.map(|energy| both - energy.min(0.5 * both));
        let apart = bits(left.energy[band], left.threshold[band]) + bits(right.energy[band], right.threshold[band]);
        let joined = bits(energies[0], middle) + bits(energies[1], side);
        if joined >= apart {
            return false;
        }
        a.copy_from_slice(&sums);
        b.copy_from_slice(&differences);
        [left.energy[band], right.energy[band]] = energies;
        [left.threshold[band], right.threshold[band]] = [middle, side];
        true
    };
    layout.lines.iter().enumerate().map(each).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bits::BitReader;
    use crate::digest::Digest;
    use crate::math::sin_pi;
    use crate::test_files::Random;

    fn settings(sample_rate: u32, channels: usize, bit_rate: u32) -> Settings {
        Settings::new(Request { sample_rate, channels, bit_rate }).ok().unwrap()
    }

    /// Something of everything: tones, noise, silence, and clicks.
    fn sound(count: usize, channels: usize) -> Vec<Vec<f32>> {
        let mut random = Random(11);
        let of_channel = |channel: usize| {
            let sample = |i: usize| {
                let noise = random.value();
                let value = match i / 4096 % 4 {
                    0 => 0.4 * sin_pi((i * (30 + 7 * channel)) as f64 / 1000.0) + 0.1 * sin_pi(i as f64 * 0.31),
                    1 => 0.3 * noise,
                    2 => 0.0,
                    _ => if i % 1500 < 40 { noise } else { 0.001 * noise },
                };
                value as f32
            };
            // Not from the first sample on, which is 0.
            (700..700 + count).map(sample).collect()
        };
        (0..channels).map(of_channel).collect()
    }

    /// Encode in parts of a length.
    fn encode(settings: &Settings, sound: &[Vec<f32>], part: usize) -> Vec<Encoded> {
        let mut encoder = Encoder::new(settings);
        let mut frames = Vec::new();
        for start in (0..sound[0].len()).step_by(part) {
            let parts: Vec<&[f32]> = sound.iter().map(|samples| &samples[start..(start + part).min(samples.len())]).collect();
            frames.extend(encoder.push(&parts).ok().unwrap());
        }
        frames.extend(encoder.finish().ok().unwrap());
        frames
    }

    /// The decibels between the sound and the error.
    fn distance(sound: &[Vec<f32>], frames: &[Encoded]) -> f64 {
        let (mut signal, mut error) = (0.0, 1e-20);
        for (channel, samples) in sound.iter().enumerate() {
            let played = frames.iter().flat_map(|frame| &frame.played[channel]).skip(PRIMING);
            for (&sample, &played) in samples.iter().zip(played) {
                signal += sample as f64 * sample as f64;
                error += (sample as f64 - played as f64) * (sample as f64 - played as f64);
            }
        }
        10.0 * log10(signal / error)
    }

    #[test]
    fn a_new_decoder_plays_what_the_encoder_says() {
        for (i, &sample_rate) in SAMPLE_RATES.iter().enumerate() {
            let channels = 1 + i % 2;
            let sound = sound(17000, channels);
            let limits = [FEWEST_BITS, MOST_BITS].map(|bits| (bits * channels as i64 * sample_rate as i64 / 1024) as u32);
            for bit_rate in [limits[0], limits[0] * 6, limits[1]] {
                let settings = settings(sample_rate, channels, bit_rate);
                let frames = encode(&settings, &sound, 5000);
                assert_eq!(frames.len(), 17000usize.div_ceil(FRAME) + 1);
                let mut decoder = Decoder::new(Config::parse(&settings.config()).ok().unwrap());
                let mut bits = 0;
                for frame in &frames {
                    let mut played = vec![Vec::new(); channels];
                    decoder.decode(&frame.data, &mut played).ok().unwrap();
                    assert!(played == frame.played);
                    bits += 8 * frame.data.len() as i64;
                }
                // The rate is kept, but for what a decoder can hold in advance.
                assert!(bits <= settings.mean() * frames.len() as i64 + settings.reserve(), "{sample_rate} {bit_rate}: {bits}");
                let least = if bit_rate == limits[0] { 0.5 } else if bit_rate == limits[1] { 30.0 } else { 6.0 };
                let distance = distance(&sound, &frames);
                assert!(distance > least, "{sample_rate} Hz, {bit_rate}: {distance} dB");
            }
        }
    }

    #[test]
    fn every_length_is_encoded_whole() {
        let settings = settings(48000, 2, 192000);
        for length in [1, 2, 447, 1023, 1024, 1025, 2047, 2048, 2049, 7000] {
            let sound = sound(length, 2);
            let whole = encode(&settings, &sound, length);
            assert_eq!(whole.len(), length.div_ceil(FRAME) + 1, "{length} samples");
            assert!(distance(&sound, &whole) > 10.0, "{length} samples");
            for part in [1, 1000] {
                let parts = encode(&settings, &sound, part);
                assert!(whole.iter().zip(&parts).all(|(a, b)| a.data == b.data) && whole.len() == parts.len());
            }
        }
        assert!(Encoder::new(&settings).finish().ok().unwrap().is_empty());
    }

    #[test]
    fn a_frame_that_says_something_else_is_not_returned() {
        let settings = settings(48000, 2, 128000);
        let encoder = Encoder::new(&settings);
        let data = &encode(&settings, &sound(3000, 2), 3000)[1].data;
        let channels = Decoder::read(settings.config, data).ok().unwrap();
        let mut meant: Vec<[f32; FRAME]> = channels.iter().map(|channel| channel.lines).collect();
        assert!(encoder.read_again(data, &meant).is_ok());
        let code = |data: &[u8], meant: &[[f32; FRAME]]| encoder.read_again(data, meant).err().map(|e| e.code);
        // Bytes behind the end of a frame mean nothing, but take up space.
        let with_bytes = |size: usize| [&data[..], &vec![0; size - data.len()]].concat();
        assert_eq!(code(&with_bytes(1536), &meant), None);
        assert_eq!(code(&with_bytes(1537), &meant).as_deref(), Some("mismatch"));
        assert_eq!(code(data, &meant[..1]).as_deref(), Some("mismatch"));
        let line = meant[1].iter().position(|&line| line != 0.0).unwrap();
        meant[1][line] = -meant[1][line];
        assert_eq!(code(data, &meant).as_deref(), Some("mismatch"));
    }

    #[test]
    fn two_equal_channels_are_a_middle_without_a_side() {
        let settings = settings(48000, 2, 128000);
        let one = sound(4000, 1).remove(0);
        for frame in &encode(&settings, &[one.clone(), one], 4000)[..3] {
            assert_eq!(frame.played[0], frame.played[1]);
            // Behind the kind of the element, its number, and the windows.
            let mut bits = BitReader::new(&frame.data);
            let sequence = bits.read(11).ok().unwrap() & 3;
            bits.read(if sequence == 2 { 12 } else { 8 }).ok().unwrap();
            assert_eq!(bits.read(2).ok(), Some(2));
        }
    }

    #[test]
    fn the_bytes_do_not_depend_on_the_system() {
        let mut digest = Digest::new();
        let mut size = 0;
        for frame in encode(&settings(44100, 2, 128000), &sound(40000, 2), 40000) {
            size += frame.data.len();
            digest.update(&frame.data);
        }
        // These change whenever the encoder decides otherwise.
        assert_eq!((size, digest.finish().as_str()), (16351, "d51a15e69805bebc705d720f2a0f9718"));
    }

    #[test]
    fn what_cannot_be_encoded_is_refused() {
        let error = |sample_rate, channels, bit_rate| Settings::new(Request { sample_rate, channels, bit_rate }).err().map(|e| e.code);
        assert_eq!(error(48000, 2, 128000), None);
        assert_eq!(error(44000, 2, 128000).as_deref(), Some("unsupported_sample_rate"));
        assert_eq!(error(48000, 3, 128000).as_deref(), Some("unsupported_channel_config"));
        assert_eq!(error(48000, 0, 128000).as_deref(), Some("unsupported_channel_config"));
        assert_eq!(error(48000, 1, 4000).as_deref(), Some("invalid_request"));
        assert_eq!(error(48000, 1, 288001).as_deref(), Some("invalid_request"));
        let mut encoder = Encoder::new(&settings(48000, 2, 128000));
        for (left, right) in [(&[0.0f32; 4][..], &[0.0f32; 3][..]), (&[f32::NAN], &[0.0]), (&[0.0], &[f32::INFINITY]), (&[9.0], &[0.0])] {
            assert_eq!(encoder.push(&[left, right]).err().map(|e| e.code).as_deref(), Some("invalid_request"));
        }
        assert!(encoder.push(&[&[0.0]]).is_err());
    }

    /// Values up to a limit, and lines with their signs.
    fn values(random: &mut Random, count: usize, limit: u64) -> (Vec<f32>, Vec<i16>) {
        (0..count).map(|_| (random.value() as f32, random.below(limit + 1) as i16)).unzip()
    }

    #[test]
    fn the_bits_of_a_band_are_those_that_are_written() {
        let mut random = Random(5);
        for limit in [0, 1, 2, 4, 7, 12, 15, 16, 17, 40, 8191] {
            for _ in 0..20 {
                let (lines, values) = values(&mut random, 16, limit);
                let largest = values.iter().max().copied().unwrap();
                for (book, cost) in costs(&lines, &values).into_iter().enumerate() {
                    let reach = [0, 1, 1, 2, 2, 4, 4, 7, 7, 12, 12, 8191][book];
                    assert_eq!(cost.is_some(), largest <= reach, "{largest} in the codebook {book}");
                    let Some(cost) = cost else { continue };
                    let mut bits = BitWriter::default();
                    write_lines(&mut bits, book as u8, &lines, &values);
                    assert_eq!(bits.position(), cost as usize);
                    let mut read = [0; 16];
                    if book > 0 {
                        super::super::read_lines(&mut BitReader::new(&bits.finish()), book, &mut read).ok().unwrap();
                    }
                    let meant = lines.iter().zip(&values).map(|(line, &value)| if *line < 0.0 { -value as i32 } else { value as i32 });
                    assert!(meant.eq(read));
                }
            }
        }
    }

    #[test]
    fn the_sections_take_the_fewest_bits() {
        // Every way to give four bands one of four codebooks.
        const BOOKS: [usize; 4] = [0, 1, 5, 11];
        let mut random = Random(6);
        for _ in 0..300 {
            let mut costs = [[None; 12]; 4];
            for costs in &mut costs {
                BOOKS.iter().for_each(|&book| costs[book] = (random.below(3) > 0).then(|| random.below(40) as u32));
                costs[11] = costs[11].or(Some(30));
                costs[0] = costs[0].map(|_| 0);
            }
            let bits = |choice: usize| -> Option<u32> {
                let books: Vec<usize> = (0..4).map(|band| BOOKS[choice >> (2 * band) & 3]).collect();
                let lines: Option<u32> = books.iter().zip(&costs).map(|(&book, costs)| costs[book]).sum();
                let repeated = books.iter().zip(&costs).filter(|(book, costs)| **book != 0 && costs[0].is_some()).count();
                let sections = books.chunk_by(|a, b| a == b).map(|same| Section { book: 0, bands: same.len() }.bits(3)).sum::<u32>();
                Some(lines? + repeated as u32 + sections)
            };
            let fewest = (0..256).filter_map(bits).min().unwrap();
            let (sections, needed) = divide(&costs, 3);
            assert_eq!(needed, fewest);
            assert_eq!(sections.iter().map(|section| section.bands).sum::<usize>(), 4);
        }
    }
}
