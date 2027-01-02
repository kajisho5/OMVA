//! convert: writes a file with changes: another volume, subtitles as a track or drawn into
//! the pictures, another size or quality of the pictures, and filters. Everything else is
//! copied. Into GIF, APNG and WebP it writes the pictures alone.
//! Specification: docs/convert-spec.md.

use omva::digest::Digest;
use omva::filters::recipe::Recipe;
use omva::filters_sound::recipe::Recipe as SoundRecipe;
use omva::input::{read_file, Input};
use omva::limiter::{Limited, Limiter};
use omva::math::from_decibels;
use omva::measure::loudness::{Measurement, Meter};
use omva::movie::{Movie, Sample, Samples};
use omva::mux::compose::{self, Area, NewTrack, Place, Rates, Resize};
use omva::picture_encode;
use omva::reshape::Orientation;
use omva::mux::{self, container, passed, Check, Names, Options, Plan, Report, Section, Value};
use omva::output::{differs_from, write_failed, Temporary};
use omva::sound::Sound;
use omva::sound_encode::{Codec, Encoder, Frame, Wish, CODECS};
use omva::subtitles::{self, read_sample, Changes, Look, Subtitles};
use omva::{unsupported, PErr, R};
use std::fs::File;
use std::io::{BufWriter, Write};

#[path = "convert_animation.rs"]
mod animation;
#[path = "convert_drawn.rs"]
mod drawn;
#[path = "convert_pictures.rs"]
mod pictures;
#[path = "writer.rs"]
mod writer;

/// The result may differ from the target by so many LU, and a smaller gain is
/// not worth encoding the sound again.
const TOLERANCE: f64 = 0.1;

/// So many times the sound is encoded again to reach the target. White noise with
/// few bits needs more than one, because its loudness follows the gain in leaps.
const ATTEMPTS: usize = 8;

/// Encoding raises the peaks of a limited sound, most often by less than this. So a
/// limiter begins so many decibels below the limit, if it is allowed to do as much.
const ROOM: f64 = 0.3;

/// So many gains are tried to reach the target with a limiter, before the sound is
/// encoded. One is good if the loudness is this close to the target.
const SEARCHES: usize = 12;
const CLOSE: f64 = 0.02;

/// Results up to so many LUFS are not compared more closely.
const FAINT: f64 = -60.0;

/// The samples per channel of a frame of AAC.
const FRAME: usize = omva::aac::FRAME;

fn main() {
    if std::env::args_os().skip(1).eq(["--list-filters"]) {
        return writer::tell("convert", &["--list-filters"], omva::filters::recipe::listed);
    }
    writer::main(writer::Component {
        name: "convert",
        options: &[
            "--format",
            "--faststart",
            "--no-faststart",
            "--output",
            "--overwrite",
            "--loudness",
            "--gain",
            "--true-peak",
            "--limiter",
            "--track",
            "--sound-codec",
            "--sound-bit-rate",
            "--subtitles",
            "--language",
            "--draw-subtitles",
            "--font",
            "--font-number",
            "--crop",
            "--turn",
            "--mirror",
            "--upright",
            "--size",
            "--fit",
            "--fill",
            "--rate",
            "--qp",
            "--picture-codec",
            "--quality",
            "--filter",
            "--sound-filter",
            "--plays",
        ],
        arguments: "[--format json|xml|csv] [--faststart | --no-faststart] [--overwrite] <input> --output <path> \
                    [--loudness <LUFS> | --gain <dB>] [--true-peak <dBTP> [--limiter <dB>]] [--track <n>] \
                    [--sound-codec <name>] [--sound-bit-rate <bits/s>] [--subtitles <path> [--language <code>]] \
                    [--draw-subtitles <path> --font <path> [--font-number <n>]] [--crop <W>x<H>+<X>+<Y>] \
                    [--turn 90|180|270] [--mirror] [--upright] [--size <W>x<H> | --fit <W>x<H> | --fill <W>x<H>] \
                    [--rate <N>[/<D>]|<decimal>] [--picture-codec <name>] [--qp <n>] [--quality <1-100>] \
                    [--filter '<name> [<argument>=<value> ...]' ...] \
                    [--sound-filter '<name> [<argument>=<value> ...]' ...] \
                    [--plays <n>] | --list-filters",
        several_inputs: false,
        request: Request::read,
        run,
    })
}

// ===================== The request =====================

enum Volume {
    Loudness(f64),
    Gain(f64),
}

/// What the sound is to be.
struct Wanted {
    volume: Volume,
    true_peak: Option<f64>,
    /// By how many decibels a limiter may lower peaks. `None` if there is to be none.
    limiter: Option<f64>,
    /// The number of the track among those with sound, from 1.
    track: usize,
    /// The name of the codec. Without one it is AAC.
    codec: Option<String>,
    bit_rate: Option<u32>,
}

impl Wanted {
    fn codec(&self) -> R<Codec> {
        let Some(name) = &self.codec else { return Ok(Codec::Aac) };
        Codec::of(name).ok_or_else(|| {
            let names = CODECS.map(|codec| codec.0).join(", ");
            PErr::new("invalid_argument", "invalid_request", format!("--sound-codec does not know {name}; possible are {names}"))
        })
    }
}

/// The codec that `--picture-codec` names.
fn picture_codec(name: &str) -> R<picture_encode::Codec> {
    picture_encode::Codec::of(name).ok_or_else(|| {
        let names = picture_encode::CODECS.map(|codec| codec.0).join(", ");
        PErr::new("invalid_argument", "invalid_request", format!("--picture-codec does not know {name}; possible are {names}"))
    })
}

struct Request {
    sound: Option<Wanted>,
    /// The path of a file and its language.
    subtitles: Option<(String, [u8; 3])>,
    drawn: Option<Drawn>,
    pictures: Option<pictures::Wanted>,
    /// What `--picture-codec` says.
    picture_codec: Option<String>,
    /// What `--filter` says, in this order.
    filters: Vec<String>,
    /// What `--sound-filter` says.
    sound_filters: Vec<String>,
    /// How often an animation is played. 0 is without end.
    plays: Option<u32>,
}

/// Subtitles that are to be drawn into the pictures: the paths of their file and of a
/// font file, and the number of the font in it, from 1.
struct Drawn {
    path: String,
    font: String,
    number: usize,
}

impl Request {
    /// `None` if a value is wrong, if an option lacks the one to which it
    /// belongs, or if there is nothing to change.
    fn read(options: &Options) -> Option<Request> {
        let number = |value: &str| value.parse::<f64>().ok();
        let language = |value: &str| {
            let letters: [u8; 3] = value.as_bytes().try_into().ok()?;
            letters.iter().all(u8::is_ascii_lowercase).then_some(letters)
        };
        let volume = match (options.value("--loudness", number)?, options.value("--gain", number)?) {
            (Some(_), Some(_)) => return None,
            (Some(target), None) => Some(Volume::Loudness(target)),
            (None, gain) => gain.map(Volume::Gain),
        };
        let true_peak = options.value("--true-peak", number)?;
        let limiter = options.value("--limiter", number)?;
        let track = options.value("--track", |value| value.parse().ok())?;
        let bit_rate = options.value("--sound-bit-rate", |value| value.parse().ok())?;
        let is_about_sound = true_peak.is_some() || track.is_some() || bit_rate.is_some();
        let subtitles = options.value("--subtitles", |path| Some(path.to_string()))?;
        let language = options.value("--language", language)?;
        let size = options.value("--size", pictures::Size::read)?.map(pictures::Frame::Size);
        let fit = options.value("--fit", pictures::both)?.map(|(width, height)| pictures::Frame::Fit(width, height));
        let fill = options.value("--fill", pictures::both)?.map(|(width, height)| pictures::Frame::Fill(width, height));
        let mut frames = [size, fit, fill].into_iter().flatten();
        let frame = frames.next();
        if frames.next().is_some() {
            return None;
        }
        let crop = options.value("--crop", pictures::part)?;
        let quarters = |degrees: &str| ["0", "90", "180", "270"].iter().position(|&text| text == degrees).filter(|&count| count > 0);
        let turned = options.value("--turn", quarters)?.map_or(Orientation::UPRIGHT, |count| Orientation::quarters(count as u32));
        let turn = if options.is_given("--mirror") { turned.then(Orientation::MIRRORED) } else { turned };
        let is_upright = options.is_given("--upright");
        let rate = options.value("--rate", omva::mux::rate)?;
        let qp = options.value("--qp", |value| value.parse().ok())?;
        let quality = options.value("--quality", |value| value.parse().ok())?;
        let picture_codec = options.value("--picture-codec", |name| Some(name.to_string()))?;
        let path = |name| options.value(name, |path| Some(path.to_string()));
        let number = options.value("--font-number", |value| value.parse().ok())?;
        let drawn = match (path("--draw-subtitles")?, path("--font")?) {
            (Some(path), Some(font)) => Some(Drawn { path, font, number: number.unwrap_or(1) }),
            (None, None) if number.is_none() => None,
            _ => return None,
        };
        let sound_filters: Vec<String> = options.all("--sound-filter").map(str::to_string).collect();
        let codec = options.value("--sound-codec", |name| Some(name.to_string()))?;
        // Filters and another codec alone leave the volume as it is.
        let volume = volume.or((!sound_filters.is_empty() || codec.is_some()).then_some(Volume::Gain(0.0)));
        let filters: Vec<String> = options.all("--filter").map(str::to_string).collect();
        let is_about_pictures = !filters.is_empty() || is_upright || turn != Orientation::UPRIGHT || frame.is_some() || crop.is_some() || rate.is_some();
        let is_for_screens = animation::format_of(&options.output).is_some();
        let plays = options.value("--plays", |value| value.parse().ok())?;
        let wanted = pictures::Wanted { crop, turn, is_upright, frame, rate, qp, quality, codec: None, is_for_screens };
        let pictures = (is_for_screens || is_about_pictures || qp.is_some() || quality.is_some() || picture_codec.is_some() || drawn.is_some()).then_some(wanted);
        if volume.is_none() && is_about_sound || subtitles.is_none() && language.is_some() {
            return None;
        }
        if volume.is_none() && subtitles.is_none() && pictures.is_none() {
            return None;
        }
        if limiter.is_some() && true_peak.is_none() {
            return None;
        }
        Some(Request {
            sound: volume.map(|volume| Wanted { volume, true_peak, limiter, track: track.unwrap_or(1), codec, bit_rate }),
            subtitles: subtitles.map(|path| (path, language.unwrap_or(*b"und"))),
            drawn,
            pictures,
            picture_codec,
            filters,
            sound_filters,
            plays,
        })
    }

    fn check_numbers(&self) -> R<()> {
        let refuse = |message: &str| Err(PErr::new("invalid_argument", "invalid_range", message));
        if let Some(wanted) = &self.pictures {
            let codec = self.picture_codec.as_deref().unwrap_or("h264");
            match (wanted.qp, codec) {
                (Some(52..), "h264") => return refuse("--qp must be a number from 0 to 51"),
                (Some(128..), "vp8") => return refuse("--qp must be a number from 0 to 127 for VP8"),
                _ => {}
            }
            if wanted.quality.is_some_and(|quality| !(1..=100).contains(&quality)) {
                return refuse("--quality must be a number from 1 to 100");
            }
        }
        let is_rate = |(number, parts): (u32, u32)| number > 0 && parts > 0 && number <= 1_000_000 && number.div_ceil(parts) <= 1000 && parts / number <= 1000;
        if self.pictures.is_some_and(|wanted| wanted.rate.is_some_and(|rate| !is_rate(rate))) {
            return refuse("--rate must be between one picture in 1000 seconds and 1000 in one second, with a numerator of at most 1000000");
        }
        let Some(Wanted { volume: Volume::Loudness(value) | Volume::Gain(value), true_peak, limiter, .. }) = &self.sound else {
            return Ok(());
        };
        if !value.is_finite() {
            return refuse("--loudness and --gain must be finite numbers");
        }
        if true_peak.is_some_and(|peak| !(peak.is_finite() && peak <= 0.0)) {
            return refuse("--true-peak must be a finite number and at most 0");
        }
        if limiter.is_some_and(|most| !(most.is_finite() && most >= 0.0)) {
            return refuse("--limiter must be a finite number and at least 0");
        }
        Ok(())
    }
}

fn unreachable(message: String) -> PErr {
    PErr::new("verification_failed", "target_unreachable", message)
}

// ===================== The volume =====================

/// Measures samples of which 1 is full scale.
struct Level {
    meter: Meter,
    channels: usize,
    integers: Vec<i32>,
}

impl Level {
    fn new(sound: &Sound) -> Level {
        // With 24 bits there is room for samples far beyond full scale.
        Level { meter: Meter::new(sound.channels, sound.sample_rate, 24), channels: sound.channels, integers: Vec::new() }
    }

    /// Take the samples of all channels, as many of each.
    fn push(&mut self, samples: &[&[f32]]) {
        let count = samples.first().map_or(0, |samples| samples.len());
        self.integers.resize(count * self.channels, 0);
        for (channel, samples) in samples.iter().enumerate() {
            let places = self.integers.iter_mut().skip(channel).step_by(self.channels);
            places.zip(*samples).for_each(|(place, sample)| *place = (sample * 8388608.0).round() as i32);
        }
        self.meter.push(&self.integers);
    }
}

fn borrowed(samples: &[Vec<f32>]) -> Vec<&[f32]> {
    samples.iter().map(Vec::as_slice).collect()
}

/// The sound of the input with the filters of the request.
struct Filtered {
    sound: Sound,
    recipe: Option<SoundRecipe>,
    /// The levels in front of the filters, if there are any.
    input: Option<Measurement>,
}

impl std::ops::Deref for Filtered {
    type Target = Sound;
    fn deref(&self) -> &Sound {
        &self.sound
    }
}

impl Filtered {
    fn decode(&self, mut sink: impl FnMut(&[Vec<f32>]) -> R<()>) -> R<()> {
        match &self.recipe {
            Some(recipe) => recipe.decode(&self.sound, self.sound.start_time, sink),
            None => self.sound.decode(&mut sink).map(|_| ()),
        }
    }

    fn with(mut self, texts: &[String]) -> R<Filtered> {
        if !texts.is_empty() {
            let recipe = SoundRecipe::read(&texts.iter().map(String::as_str).collect::<Vec<_>>())?;
            recipe.check(&self.sound, self.sound.start_time)?;
            self.input = Some(measure(&self, Shape { gain: 0.0, ceiling: None })?);
            self.recipe = Some(recipe);
        }
        Ok(self)
    }
}

/// What becomes of the samples: a gain, and a limiter if there is a ceiling. Both
/// in decibels.
#[derive(Clone, Copy)]
struct Shape {
    gain: f64,
    ceiling: Option<f64>,
}

/// Hands on the samples in their new shape, part by part.
fn shaped(sound: &Filtered, shape: Shape, mut take: impl FnMut(&[Vec<f32>]) -> R<()>) -> R<Limited> {
    let factor = from_decibels(shape.gain);
    let limiter = |ceiling| Limiter::new(sound.channels, sound.sample_rate, shape.gain, ceiling);
    let mut limiter = shape.ceiling.map(limiter);
    let mut output = vec![Vec::new(); sound.channels];
    sound.decode(|samples| {
        match &mut limiter {
            Some(limiter) => limiter.push(&borrowed(samples), &mut output),
            None => {
                for (output, samples) in output.iter_mut().zip(samples) {
                    output.clear();
                    output.extend(samples.iter().map(|&sample| (sample as f64 * factor) as f32));
                }
            }
        }
        take(&output)
    })?;
    let Some(limiter) = limiter else { return Ok(Limited::default()) };
    let limited = limiter.finish(&mut output);
    take(&output)?;
    Ok(limited)
}

fn measure(sound: &Filtered, shape: Shape) -> R<Measurement> {
    let mut level = Level::new(sound);
    shaped(sound, shape, |samples| {
        level.push(&borrowed(samples));
        Ok(())
    })?;
    Ok(level.meter.finish())
}

/// The sound of the input, and what is to become of it.
struct Change {
    sound: Filtered,
    level: Measurement,
    shape: Shape,
    /// The loudness that it has in this shape before it is encoded, and the one
    /// that it is to have.
    shaped: Option<f64>,
    loudness: Option<f64>,
    limited: Limited,
    /// `None` if the sound is copied.
    encoder: Option<Wish>,
}

/// The gain in decibels that fulfils the request if nothing else is done.
fn choose_gain(wanted: &Wanted, level: &Measurement) -> R<f64> {
    match wanted.volume {
        Volume::Gain(gain) => Ok(gain),
        // Nothing is worth a second encoding if the target is reached already.
        Volume::Loudness(target) if level.integrated_lufs.is_some_and(|is| (is - target).abs() <= TOLERANCE) => Ok(0.0),
        Volume::Loudness(target) => level.gain_to(target).ok_or_else(|| {
            let reason = level.note.as_deref().unwrap_or("it is not measurable");
            unreachable(format!("the loudness cannot be changed to {target:.2} LUFS because the sound has none: {reason}"))
        }),
    }
}

/// The shape with this gain in which no peak is above the limit. `room` is how far
/// below the limit the peaks have to be, which is known only after the sound was
/// encoded. Refused if that takes a limiter, and it is not allowed to do as much.
fn choose_shape(wanted: &Wanted, sound: &Filtered, level: &Measurement, gain: f64, room: Option<f64>) -> R<Shape> {
    let (name, unit, peak, limit) = match wanted.true_peak {
        Some(limit) => ("true peak", "dBTP", level.true_peak_dbtp, limit),
        // What is beyond full scale already can stay there.
        None => ("sample peak", "dBFS", level.sample_peak_dbfs, sound.input.as_ref().unwrap_or(level).sample_peak_dbfs.map_or(0.0, |peak| peak.max(0.0))),
    };
    let ceiling = limit - room.unwrap_or(0.0);
    let Some(peak) = peak.filter(|peak| peak.is_finite() && peak + gain > ceiling) else {
        return Ok(Shape { gain, ceiling: None });
    };
    let reduction = peak + gain - ceiling;
    let most = wanted.limiter.unwrap_or(0.0);
    if wanted.limiter.is_some() && reduction <= most {
        let further = if room.is_none() { ROOM.min(most - reduction) } else { 0.0 };
        return Ok(Shape { gain, ceiling: Some(ceiling - further) });
    }

    let stated = |loudness: Option<f64>| loudness.map_or(String::new(), |loudness| format!(", which gives {loudness:.2} LUFS"));
    // Rounded down, so that it is possible as it is stated.
    let rounded = |gain: f64| (gain * 100.0).floor() / 100.0;
    Err(unreachable(if wanted.limiter.is_some() {
        // Only an estimate, because it depends on how far encoding raises the peaks.
        let ceiling = if room.is_none() { ceiling - ROOM } else { ceiling };
        let possible = rounded(ceiling + most - peak);
        let result = stated(measure(sound, Shape { gain: possible, ceiling: Some(ceiling) })?.integrated_lufs);
        let reason = if room.is_some() { "; encoding raises the peaks, which a higher bit rate does less" } else { "" };
        format!(
            "with a gain of {gain:.2} dB the limiter would have to lower peaks by {reduction:.2} dB, more than the \
             {most:.2} dB that --limiter allows; a gain of about {possible:.2} dB is possible{result}{reason}"
        )
    } else {
        let greatest = rounded(ceiling - peak);
        let result = stated(level.loudness_with(greatest));
        format!(
            "a gain of {gain:.2} dB would raise the {name} from {peak:.2}{behind} to {:.2} {unit}, above {limit:.2}; the greatest \
             possible gain is {greatest:.2} dB{result}; for more, --true-peak and --limiter together lower only the peaks",
            peak + gain,
            behind = if sound.recipe.is_some() { " behind the filters" } else { "" }
        )
    }))
}

/// The shape in which the sound has the loudness `target` before it is encoded, and
/// the loudness that it really has. The search begins with `gain`.
fn search(wanted: &Wanted, sound: &Filtered, level: &Measurement, target: f64, gain: f64, room: Option<f64>) -> R<(Shape, Option<f64>)> {
    // Without a limiter, the first gain is right or refused.
    let greatest = match (wanted.limiter, wanted.true_peak, level.true_peak_dbtp) {
        (Some(most), Some(limit), Some(peak)) => limit - room.unwrap_or(0.0) + most - peak - 1e-9,
        _ => f64::INFINITY,
    };
    let shape_with = |gain| choose_shape(wanted, sound, level, gain, room);
    let found = solve(target, gain, greatest, |gain| loudness_in(sound, level, shape_with(gain)?))?;
    match found {
        Solved::Nearest(gain, loudness) => Ok((shape_with(gain)?, loudness)),
        // This is refused, with the reason.
        Solved::Beyond(gain) => shape_with(gain).map(|shape| (shape, None)),
    }
}

/// What a search for a gain has found.
#[derive(Debug, PartialEq)]
enum Solved {
    /// The gain with which the loudness is nearest to the target, and this loudness.
    Nearest(f64, Option<f64>),
    /// It takes more than the greatest gain, about this one.
    Beyond(f64),
}

/// Search the gain with which `loudness_at` gives the target. The loudness rises
/// with the gain, by at most a decibel for each, but it can leap where a part of
/// the sound begins to count.
fn solve(target: f64, first: f64, greatest: f64, mut loudness_at: impl FnMut(f64) -> R<Option<f64>>) -> R<Solved> {
    let mut gain = first;
    let mut last: Option<(f64, f64)> = None;
    let (mut below, mut above) = (None, None);
    let mut best = (f64::INFINITY, first, None);
    for _ in 0..SEARCHES {
        let tried = gain.min(greatest);
        let result = loudness_at(tried)?;
        let Some(loudness) = result else { return Ok(Solved::Nearest(tried, None)) };
        let missing = target - loudness;
        if missing.abs() < best.0 {
            best = (missing.abs(), tried, result);
        }
        if missing.abs() <= CLOSE {
            break;
        }
        if tried == greatest && missing > 0.0 {
            match missing > TOLERANCE {
                true => return Ok(Solved::Beyond(gain.max(tried + missing))),
                false => break,
            }
        }
        *(if missing > 0.0 { &mut below } else { &mut above }) = Some((tried, loudness));
        gain = match (below, above) {
            (Some(below), Some(above)) => {
                let part = (target - below.1) / (above.1 - below.1);
                below.0 + (above.0 - below.0) * f64::clamp(part, 0.1, 0.9)
            }
            // A limiter takes some of the loudness away. How much, the last step
            // has shown.
            _ => tried + missing / last.map_or(1.0, |last| ((loudness - last.1) / (tried - last.0)).clamp(0.1, 1.0)),
        };
        last = Some((tried, loudness));
    }
    Ok(Solved::Nearest(best.1, best.2))
}

/// The loudness of the sound in this shape before it is encoded.
fn loudness_in(sound: &Filtered, level: &Measurement, shape: Shape) -> R<Option<f64>> {
    Ok(match shape.ceiling {
        Some(_) => measure(sound, shape)?.integrated_lufs,
        None => level.loudness_with(shape.gain),
    })
}

// ===================== New samples =====================

/// The file for the samples of new tracks.
struct Data<'a> {
    file: BufWriter<&'a File>,
    length: u64,
}

/// The samples of a track that is being written, and a digest of their bytes.
struct Making {
    samples: Samples,
    digest: Digest,
}

impl Making {
    fn new() -> Making {
        Making { samples: Samples::default(), digest: Digest::new() }
    }

    fn finish(self) -> Made {
        Made { digest: with_sizes(self.digest, &self.samples), samples: self.samples }
    }
}

/// All new samples of a track.
#[derive(Default)]
struct Made {
    samples: Samples,
    digest: String,
}


impl Data<'_> {
    /// `shift` is the composition offset.
    fn add(&mut self, made: &mut Making, bytes: &[u8], duration: u32, shift: i32, sync: bool) -> R<()> {
        let size = u32::try_from(bytes.len()).map_err(|_| unsupported("unsupported_format", "a sample is too large"))?;
        let sample = Sample { offset: self.length, size, time: 0, duration, shift, sync, depends: 0, entry: 0 };
        made.samples.push(1, &sample);
        self.write(made, bytes)
    }

    /// Add samples of the same size that last one unit each.
    fn add_even(&mut self, made: &mut Making, bytes: &[u8], count: usize) -> R<()> {
        let long = || unsupported("unsupported_format", "a part of the sound is too long");
        let size = u32::try_from(bytes.len() / count.max(1)).map_err(|_| long())?;
        let sample = Sample { offset: self.length, size, time: 0, duration: 1, shift: 0, sync: true, depends: 0, entry: 0 };
        made.samples.push(u32::try_from(count).map_err(|_| long())?, &sample);
        self.write(made, bytes)
    }

    fn write(&mut self, made: &mut Making, bytes: &[u8]) -> R<()> {
        made.digest.update(bytes);
        self.length += bytes.len() as u64;
        self.file.write_all(bytes).map_err(write_failed)
    }
}

/// The digest of the bytes of some samples, together with their sizes.
fn with_sizes(mut digest: Digest, samples: &Samples) -> String {
    for (count, size) in samples.sizes().runs() {
        digest.update(&[count.to_be_bytes(), size.to_be_bytes()].concat());
    }
    digest.finish()
}

/// A track of a movie read back: the digest that [`Making`] formed of it.
fn read_back(movie: &Movie, track: usize) -> R<String> {
    let (mut digest, mut bytes) = (Digest::new(), Vec::new());
    let samples = &movie.tracks[track].samples;
    let mut places = samples.places(0..samples.count());
    while let Some(row) = places.next_row(1 << 20, usize::MAX) {
        bytes.resize(row.bytes as usize, 0);
        movie.read(row.offset, &mut bytes)?;
        digest.update(&bytes);
    }
    Ok(with_sizes(digest, samples))
}

// ===================== The sound track =====================

/// A new track with sound.
struct SoundTrack {
    made: Made,
    /// What a decoder plays of it.
    level: Measurement,
    /// A digest of that.
    played: String,
    rates: Rates,
    entry: Entry,
    /// How many samples were beyond full scale, which the codec cannot express.
    clipped: u64,
}

/// What describes the codec of the new track.
enum Entry {
    /// The AudioSpecificConfig of AAC.
    Aac(Vec<u8>),
    /// A whole sample entry.
    Other(Vec<u8>),
}

/// A digest of the samples that a decoder plays, by channel.
struct Played(Vec<Digest>);

impl Played {
    fn new(channels: usize) -> Played {
        Played((0..channels).map(|_| Digest::new()).collect())
    }

    fn push(&mut self, samples: &[&[f32]]) {
        for (digest, samples) in self.0.iter_mut().zip(samples) {
            let mut bytes = [0; 4096];
            for samples in samples.chunks(1024) {
                bytes.chunks_exact_mut(4).zip(samples).for_each(|(place, sample)| place.copy_from_slice(&(sample + 0.0).to_le_bytes()));
                digest.update(&bytes[..4 * samples.len()]);
            }
        }
    }

    fn finish(self) -> String {
        self.0.into_iter().map(Digest::finish).collect::<Vec<_>>().join(" ")
    }
}

/// Collects frames, and measures what a decoder plays for them.
struct Frames<'a, 'b> {
    data: &'a mut Data<'b>,
    made: Making,
    level: Level,
    played: Played,
    /// The first bytes of the first frame.
    first: Vec<u8>,
    /// How many samples of each channel come before the sound, and how many of
    /// it are left.
    priming: usize,
    left: u64,
}

impl Frames<'_, '_> {
    fn take(&mut self, frames: Vec<Frame>) -> R<()> {
        for frame in frames {
            let length = frame.length();
            if self.first.is_empty() {
                self.first = frame.data[..frame.data.len().min(64)].to_vec();
            }
            match frame.is_divided {
                true => self.data.add_even(&mut self.made, &frame.data, length)?,
                false => self.data.add(&mut self.made, &frame.data, length as u32, 0, true)?,
            }
            let first = self.priming.min(length);
            let count = self.left.min((length - first) as u64);
            let played: Vec<&[f32]> = frame.played.iter().map(|samples| &samples[first..first + count as usize]).collect();
            self.level.push(&played);
            self.played.push(&played);
            self.priming -= first;
            self.left -= count;
        }
        Ok(())
    }
}

/// What the sample entry of AAC states about the sizes of the frames.
fn rates(samples: &Samples, sound: &Sound, codec: Codec) -> Rates {
    let bits = |bytes: u64| u32::try_from(bytes * 8).unwrap_or(u32::MAX);
    let average = samples.bytes(0..samples.count()) as u128 * sound.sample_rate as u128 / samples.length().max(1) as u128;
    let average = bits(average as u64);
    if codec != Codec::Aac {
        return Rates { buffer: 0, greatest: 0, average };
    }
    let sizes: Vec<u64> = samples.sizes().from(0).map(u64::from).collect();
    // As many frames as begin within a second.
    let second = (sound.sample_rate as usize).div_ceil(FRAME).min(sizes.len());
    let mut sum: u64 = sizes[..second].iter().sum();
    let mut greatest = sum;
    for (next, first) in sizes[second..].iter().zip(&sizes) {
        sum = sum + next - first;
        greatest = greatest.max(sum);
    }
    Rates { buffer: 6144 / 8 * sound.channels as u32, greatest: bits(greatest), average }
}

/// Encode the sound in this shape.
fn encode(sound: &Filtered, wish: Wish, is_for_quicktime: bool, shape: Shape, data: &mut Data) -> R<(SoundTrack, Limited)> {
    let mut encoder = Encoder::new(wish)?;
    let priming = wish.codec.priming();
    let (level, played) = (Level::new(sound), Played::new(sound.channels));
    let mut frames = Frames { data, made: Making::new(), level, played, first: Vec::new(), priming, left: sound.samples };
    let mut count = 0;
    let limited = shaped(sound, shape, |samples| {
        count += samples[0].len() as u64;
        frames.take(encoder.push(&borrowed(samples))?)
    })?;
    frames.take(encoder.finish()?)?;
    if count != sound.samples || frames.left > 0 {
        return Err(PErr::new("verification_failed", "mismatch", "the sound does not have as many samples as the file states"));
    }
    let (mut made, level, played) = (frames.made.finish(), frames.level, frames.played.finish());
    // The media ends with the sound, within its last frame.
    let behind = made.samples.length() - (priming as u64 + sound.samples) as i64;
    made.samples.lengthen(-behind).ok_or_else(|| unsupported("unsupported_format", "the sound is too long"))?;
    let entry = match encoder.config() {
        Some(config) => Entry::Aac(config),
        None => Entry::Other(encoder.entry(is_for_quicktime, &frames.first)?),
    };
    let rates = rates(&made.samples, sound, wish.codec);
    Ok((SoundTrack { made, level: level.meter.finish(), played, rates, entry, clipped: encoder.clipped }, limited))
}

/// Encode the sound in the shape of `change`. If encoding changes the loudness too
/// much, as the noise of a low bit rate can, or raises a peak above the limit, again
/// in other shapes. `change` states the last one then.
fn encode_to(wanted: &Wanted, change: &mut Change, wish: Wish, is_for_quicktime: bool, data: &mut Data) -> R<SoundTrack> {
    let (mut track, mut limited) = encode(&change.sound, wish, is_for_quicktime, change.shape, data)?;
    let mut room = None;
    for _ in 0..ATTEMPTS {
        let (level, limit) = (&track.level, wanted.true_peak.filter(|_| wanted.limiter.is_some()));
        let above = level.true_peak_dbtp.zip(limit).map_or(0.0, |(peak, limit)| peak - limit);
        let is_good = is_near(change.loudness, level.integrated_lufs);
        if above <= 0.0 && is_good {
            break;
        }
        if track.clipped > 0 && !is_good {
            // More gain would only cut more of them off.
            let peak = change.level.sample_peak_dbfs.map_or(0.0, |peak| peak + change.shape.gain);
            let message = format!(
                "{} samples are beyond full scale, by up to {peak:.2} dB. {} has no room for them, and without them the loudness is {:.2} instead of {:.2} LUFS; a --gain that is {:.2} dB lower leaves none beyond it, and pcm_f32le keeps them",
                track.clipped,
                wish.codec.name(),
                level.integrated_lufs.unwrap_or(f64::NEG_INFINITY),
                change.loudness.unwrap_or(f64::NEG_INFINITY),
                (peak * 100.0).ceil() / 100.0,
            );
            return Err(PErr::new("verification_failed", "target_unreachable", &message));
        }
        if let Some(limit) = limit.filter(|_| above > 0.0) {
            // Where the peaks were before the sound was encoded, less what that has
            // added, and a little more, because the next noise is another one.
            let raised = change.level.true_peak_dbtp.map_or(limit, |peak| peak + change.shape.gain);
            let ceiling = change.shape.ceiling.map_or(raised, |ceiling| ceiling.min(raised)) - above - 0.05;
            room = Some(f64::max(room.unwrap_or(0.0), limit - ceiling));
        }
        if let (Volume::Gain(requested), true) = (&wanted.volume, above > 0.0) {
            // With another ceiling, the requested gain gives another loudness.
            let shape = choose_shape(wanted, &change.sound, &change.level, *requested, room)?;
            change.loudness = loudness_in(&change.sound, &change.level, shape)?;
            if is_good {
                // Only the peaks are wrong, so the gain stays.
                change.shape = choose_shape(wanted, &change.sound, &change.level, change.shape.gain, room)?;
                change.shaped = loudness_in(&change.sound, &change.level, change.shape)?;
                (track, limited) = encode(&change.sound, wish, is_for_quicktime, change.shape, data)?;
                continue;
            }
        }
        // What encoding adds is taken away before.
        let target = change.loudness.zip(level.integrated_lufs).zip(change.shaped).map(|((is_to, is), was)| is_to - (is - was));
        let Some(target) = target else { break };
        let Change { sound, level, shape, .. } = &*change;
        let gain = shape.gain + if is_good { 0.0 } else { target - change.shaped.unwrap_or(target) };
        (change.shape, change.shaped) = search(wanted, sound, level, target, gain, room)?;
        // What was written before stays in the temporary file. Nothing refers to it.
        (track, limited) = encode(&change.sound, wish, is_for_quicktime, change.shape, data)?;
    }
    change.limited = limited;
    Ok(track)
}

/// Whether two values of the loudness count as the same.
fn is_near(a: Option<f64>, b: Option<f64>) -> bool {
    // Near the absolute gate at -70 LUFS the least difference decides whether a
    // part of the sound counts.
    let is_faint = |value: Option<f64>| value.is_none_or(|value| value <= FAINT);
    a.zip(b).is_some_and(|(a, b)| (a - b).abs() <= TOLERANCE) || is_faint(a) && is_faint(b)
}

/// Refuse a result that is not what was requested. `level` is that of the new track.
fn check_level(level: &Measurement, change: &Change, wanted: &Wanted) -> R<Vec<Check>> {
    let loudness = change.loudness;
    let mut checks = Vec::new();
    let text = |value: Option<f64>| value.map_or("none".to_string(), |value| format!("{value:.2}"));
    let name = |name: &str| format!("sound.{name}");
    checks.push(Check {
        name: name("integrated_loudness"),
        expected: text(loudness),
        actual: text(level.integrated_lufs),
        ok: is_near(level.integrated_lufs, loudness),
    });
    if let Some(limit) = wanted.true_peak {
        let ok = level.true_peak_dbtp.is_none_or(|peak| peak <= limit);
        let (expected, actual) = (format!("at most {limit:.2}"), text(level.true_peak_dbtp));
        checks.push(Check { name: name("true_peak"), expected, actual, ok });
    }
    if let Some(most) = wanted.limiter {
        // What the limiter did, not what was calculated before. The peaks may be
        // limited by a hundredth more, because its gains are rounded down.
        let ok = change.limited.reduction <= most + 0.01;
        let actual = text(Some(change.limited.reduction));
        checks.push(Check { name: name("limiter"), expected: format!("at most {most:.2}"), actual, ok });
    }
    match checks.iter().find(|check| !check.ok) {
        Some(Check { name, expected, actual, .. }) => {
            let help = "a higher bit rate changes it less";
            Err(unreachable(format!("encoding has changed the sound too much: {name} is {actual} instead of {expected}; {help}")))
        }
        None => Ok(checks),
    }
}

// ===================== The subtitles =====================

struct Text {
    file: Subtitles,
    look: Look,
    area: Area,
    /// When the movie ends, in thousandths of a second.
    end: u64,
}

/// `resize` states another size of the picture.
fn read_subtitles(path: &str, movie: &Movie, resize: Option<&Resize>) -> R<Text> {
    let file = subtitles::parse(&read_file(path)?)?;
    let video = movie.tracks.iter().position(|track| track.kind == "video");
    let picture = video.and_then(|track| compose::picture_area(movie, track));
    let picture = picture.ok_or_else(|| unsupported("no_video_track", "the file has no picture in which subtitles could be shown"))?;
    let picture = resize.map_or(picture, |resize| resize.area(picture));
    // At the bottom, as high as two lines.
    let height = f64::round(0.15 * picture.height);
    let area = Area { x: picture.x, y: picture.y + 0.85 * picture.height, width: picture.width.round(), height };
    let font_size = f64::round(0.05 * picture.height).clamp(1.0, 255.0) as u8;
    let look = Look { width: area.width as u16, height: height as u16, font_size };

    let clock = movie.clock;
    let end = (mux::length(movie, clock) * 1000).div_euclid(clock.rate).max(0) as u64;
    if let Some(late) = file.cues.iter().find(|cue| cue.start >= end) {
        let (start, end) = (late.start as f64 / 1000.0, end as f64 / 1000.0);
        let message = format!(
            "line {} of the subtitle file: the subtitle begins at {start:.3} s, but the movie ends at {end:.3} s",
            late.line
        );
        return Err(PErr::new("invalid_argument", "range_out_of_bounds", message));
    }
    Ok(Text { file, look, area, end })
}

impl Text {
    fn write(&self, data: &mut Data) -> R<Made> {
        let mut made = Making::new();
        for (time, shown) in Changes::new(&self.file.cues, self.end) {
            let duration = u32::try_from(time.end - time.start);
            let duration = duration.map_err(|_| unsupported("unsupported_format", "a subtitle is too long for a track"))?;
            data.add(&mut made, &self.look.sample(&shown)?, duration, 0, true)?;
        }
        Ok(made.finish())
    }

    /// Compare what the track shows with the subtitle file.
    fn check(&self, movie: &Movie, track: usize) -> R<Check> {
        let clock = movie.clock;
        let line = movie.timeline(track, clock);
        let mut expected = Changes::new(&self.file.cues, self.end);
        let samples = &movie.tracks[track].samples;
        let (mut count, mut bytes) = (0, Vec::new());
        let mut different = None;
        for shown in line.shown() {
            let sample = samples.range(shown.sample..shown.sample + 1).next();
            bytes.resize(sample.map_or(0, |sample| sample.size as usize), 0);
            movie.read(sample.map_or(0, |sample| sample.offset), &mut bytes)?;
            let is_same = expected.next().is_some_and(|(time, text)| {
                let times = [time.start, time.end].map(|time| clock.ticks(time as i64, 1000));
                times == [shown.start, shown.end] && read_sample(&bytes) == Some(text)
            });
            if !is_same {
                different = Some(format!("{count}, then another one"));
                break;
            }
            count += 1;
        }
        let all = Changes::new(&self.file.cues, self.end).count();
        let actual = different.unwrap_or(count.to_string());
        Ok(Check { name: "subtitles.cues".to_string(), ok: actual == all.to_string(), expected: all.to_string(), actual })
    }
}

// ===================== All together =====================

/// The sound of the track `track` of a movie that is open already.
fn sound_of(movie: &Movie, track: usize) -> R<Sound> {
    let sound = Sound::of_movie(Movie::read_input(movie.input().clone())?, track)?;
    sound.is_mono_or_stereo("convert")?;
    sound.check_times()?;
    Ok(sound)
}

/// The bits per second of AAC if none are requested (specification §4.4).
fn default_rate(movie: &Movie, sound: &Sound) -> u32 {
    let track = &movie.tracks[sound.stream_index];
    let (samples, channels) = (&track.samples, sound.channels as u64);
    let bits = samples.bytes(0..samples.count()) as u128 * 8 * track.timescale as u128;
    // How many bits a codec without losses needs says nothing about what AAC needs.
    let is_exact = sound.bits.is_some() || sound.codec.starts_with("pcm_");
    let average = if is_exact { 128_000 * channels } else { (bits / samples.length().max(1) as u128).min(u32::MAX as u128) as u64 };
    let most = 6144 * channels * sound.sample_rate as u64 / FRAME as u64;
    average.max(96_000 * channels).min(most) as u32
}

/// The bits of a sample of FLAC: those of the input if it has kept them. Real numbers
/// have 24 that count, and what a codec with losses gives back does not have more than 16.
fn depth(sound: &Sound) -> u8 {
    match sound.bits {
        Some(bits) => bits.next_multiple_of(8).clamp(16, 24) as u8,
        None if sound.codec.starts_with("pcm_") => 24,
        None => 16,
    }
}

/// Whether the output plays exactly the samples of the input.
fn is_lossless(change: &Change, wish: &Wish) -> bool {
    let Change { sound, shape, .. } = change;
    let is_unchanged = shape.gain == 0.0 && shape.ceiling.is_none() && sound.recipe.is_none();
    let keeps = match (wish.codec, sound.bits) {
        (Codec::Flac, Some(bits)) => bits <= wish.depth as u32,
        // Samples are 32-bit real numbers on their way, which have 24 bits that count.
        (Codec::Pcm(pcm), Some(bits)) => bits <= 24 && (pcm.is_float || bits as usize <= 8 * pcm.bytes),
        (Codec::Pcm(pcm), None) => pcm.is_float && sound.codec.starts_with("pcm_f32"),
        _ => false,
    };
    is_unchanged && keeps
}

fn run(options: &Options, request: &Request) -> R<Report> {
    let path = request.subtitles.as_ref().map(|(path, _)| path);
    let read = path.into_iter().chain(request.drawn.iter().flat_map(|drawn| [&drawn.path, &drawn.font]));
    let mut read: Vec<String> = read.cloned().collect();
    for text in request.filters.iter().chain(&request.sound_filters) {
        read.extend(omva::filters::recipe::files(text)?);
    }
    differs_from(&options.output, &read.iter().collect::<Vec<_>>())?;
    let animation = animation::format_of(&options.output);
    match animation {
        Some(_) => options.check_place()?,
        None => options.check_output()?,
    }
    request.check_numbers()?;
    if animation.is_some() {
        let others = [(request.sound.is_some(), "an option about the sound"), (request.subtitles.is_some(), "--subtitles")];
        if let Some((_, what)) = others.iter().find(|other| other.0) {
            return Err(animation::refuse(what));
        }
        if request.pictures.is_some_and(|wanted| wanted.qp.is_some()) {
            return Err(PErr::new("invalid_argument", "invalid_request", "--qp is about H.264, and GIF, APNG and WebP have no such number"));
        }
    } else if request.plays.is_some() {
        return Err(PErr::new("invalid_argument", "invalid_request", "--plays is about animations, whose names end in .gif, .apng or .webp"));
    }
    if request.plays.is_some_and(|plays| plays > 65535) {
        return Err(PErr::new("invalid_argument", "invalid_range", "--plays must be a number from 0, for without end, to 65535"));
    }
    let wanted_pictures = match (request.pictures, &request.picture_codec) {
        (Some(wanted), Some(name)) => {
            let codec = picture_codec(name)?;
            if animation.is_some() {
                return Err(PErr::new("invalid_argument", "invalid_request", "--picture-codec is about movies, and the name of the output asks for GIF, APNG or WebP"));
            }
            if wanted.qp.is_some() && !matches!(codec, picture_encode::Codec::H264 | picture_encode::Codec::Vp8) {
                return Err(PErr::new("invalid_argument", "invalid_request", format!("--qp is about h264 and vp8, and {name} has no such number")));
            }
            container::check_codec(&options.output, codec.name(), codec.needs_quicktime())?;
            Some(pictures::Wanted { codec: Some(codec), ..wanted })
        }
        (wanted, _) => wanted,
    };
    if request.pictures.is_some_and(|wanted| wanted.quality.is_some()) && request.picture_codec.as_deref() != Some("mjpeg") {
        return Err(PErr::new("invalid_argument", "invalid_request", "--quality is about --picture-codec mjpeg, and other codecs have no such number"));
    }
    // Pictures that are encoded again can have a codec that the output has no place for.
    let inputs = options.open(false, |movie, index| animation.is_none() && (request.pictures.is_none() || movie.tracks[index].kind != "video"))?;
    let movie = &inputs[0];

    let sound = match &request.sound {
        Some(wanted) => {
            let sound = Filtered { sound: sound_of(movie, wanted.track)?, recipe: None, input: None }.with(&request.sound_filters)?;
            let codec = wanted.codec()?;
            if wanted.codec.is_some() {
                container::check_codec(&options.output, codec.name(), codec.needs_quicktime())?;
            }
            let Sound { sample_rate, channels, samples, .. } = sound.sound;
            let bit_rate = codec.bit_rate(wanted.bit_rate, default_rate(movie, &sound), sample_rate, channels)?;
            let wish = Wish { codec, sample_rate, channels, samples, bit_rate, depth: depth(&sound) };
            // Refuses what the codec cannot do before the work begins.
            Encoder::new(wish)?;
            Some((wanted, sound, wish))
        }
        None => None,
    };
    let texts = request.drawn.as_ref().map(|Drawn { path, font, number }| drawn::Texts::read(path, font, *number)).transpose()?;
    let filters: Vec<&str> = request.filters.iter().map(String::as_str).collect();
    let recipe = (!filters.is_empty()).then(|| Recipe::read(&filters)).transpose()?;
    let pictures = wanted_pictures.map(|wanted| pictures::Change::new(movie, wanted, texts.as_ref(), recipe.as_ref())).transpose()?;
    if let Some((format, pictures)) = animation.zip(pictures.as_ref()) {
        return animation::run(options, &inputs, pictures, format, request.plays.unwrap_or(0));
    }
    let encoded = pictures.as_ref().and_then(|pictures| pictures.encoded_track());
    options.check_tracks(movie, false, |_, index| encoded != Some(index))?;
    let resize = pictures.as_ref().and_then(|pictures| pictures.resize);
    let text = path.map(|path| read_subtitles(path, movie, resize.as_ref())).transpose()?;
    let mut change = match sound {
        Some((wanted, sound, wish)) => {
            let level = measure(&sound, Shape { gain: 0.0, ceiling: None })?;
            let gain = choose_gain(wanted, &level)?;
            let shape = choose_shape(wanted, &sound, &level, gain, None);
            let (shape, shaped, loudness) = match (&wanted.volume, shape) {
                (Volume::Gain(_), shape) => {
                    let shape = shape?;
                    let loudness = loudness_in(&sound, &level, shape)?;
                    (shape, loudness, loudness)
                }
                // Near enough, so the gain stays 0.
                (Volume::Loudness(target), Ok(shape @ Shape { gain: 0.0, ceiling: None })) => (shape, level.integrated_lufs, Some(*target)),
                (Volume::Loudness(target), _) => {
                    let (shape, loudness) = search(wanted, &sound, &level, *target, gain, None)?;
                    (shape, loudness, Some(*target))
                }
            };
            let is_below = wanted.true_peak.is_none_or(|limit| level.true_peak_dbtp.is_none_or(|peak| peak <= limit));
            let is_same = wanted.codec.as_ref().is_none_or(|name| *name == movie.tracks[sound.stream_index].codec);
            let is_good = is_same && shape.gain.abs() <= TOLERANCE && is_below && wanted.bit_rate.is_none() && sound.recipe.is_none();
            let encoder = (!is_good).then_some(wish);
            Some(Change { sound, level, shape, shaped, loudness, limited: Limited::default(), encoder })
        }
        None => None,
    };

    let plan = |inputs| Plan { names: Names::Indexed, ..Plan::copy(inputs, options.faststart) };
    let is_sound_changed = change.as_ref().is_some_and(|change| change.encoder.is_some());
    let is_changed = text.is_some() || is_sound_changed || pictures.as_ref().is_some_and(|pictures| !pictures.is_copied());
    if !is_changed {
        let written = mux::write(&plan(&inputs), &options.output, options.overwrite)?;
        let sections = change.iter().map(|change| sound_section(change, None));
        let sections = sections.chain(pictures.iter().map(|pictures| pictures.section(None)));
        let mut report = Report::new("convert", options, &inputs, sections, written);
        report.add_to_streams("action", movie.tracks.iter().map(|_| "copied".into()));
        return Ok(report);
    }

    // An input to which nothing can be added is written as another file first.
    let mut not_carried_over = Vec::new();
    let mut plain = Vec::new();
    let ordinary = match compose::is_plain(movie)? {
        true => None,
        false => {
            let file = Temporary::create(&options.output)?;
            not_carried_over = mux::write_into(&plan(&inputs), &file)?.not_carried_over;
            plain.push(Movie::open(&file.path)?);
            Some(file)
        }
    };
    let movie = plain.first().unwrap_or(movie);
    let pictures = wanted_pictures.map(|wanted| pictures::Change::new(movie, wanted, texts.as_ref(), recipe.as_ref())).transpose()?;

    // In MP4 files, some codecs have no name or one that few programs know.
    let has_own_entry = change.as_ref().and_then(|change| change.encoder).is_some_and(|wish| matches!(wish.codec, Codec::Pcm(_) | Codec::Law(_) | Codec::Adpcm(_)));
    let has_own_entry = has_own_entry || pictures.as_ref().is_some_and(|pictures| pictures.has_own_entry());
    let is_for_quicktime = has_own_entry && container::is_named_mov(&options.output) || compose::is_for_quicktime(movie)?;
    let mut checks = Vec::new();
    let file = Temporary::create(&options.output)?;
    let mut data = Data { file: BufWriter::with_capacity(1 << 20, &file.file), length: 0 };
    let mut encoded = None;
    if let (Some(change), Some(wanted)) = (&mut change, &request.sound) {
        if let Some(wish) = change.encoder {
            let track = encode_to(wanted, change, wish, is_for_quicktime, &mut data)?;
            checks.extend(check_level(&track.level, change, wanted)?);
            encoded = Some(track);
        }
    }
    let shown = text.as_ref().map(|text| text.write(&mut data)).transpose()?;
    let drawn = pictures.as_ref().map(|pictures| pictures.encode(&mut data)).transpose()?.flatten();
    data.file.flush().map_err(write_failed)?;
    drop(data);

    let mut tracks = Vec::new();
    let mut new_level = None;
    let encoded = change.as_ref().zip(encoded.as_ref()).map(|(change, track)| (change, &change.sound, track));
    if let Some((change, sound, track)) = encoded {
        new_level = Some(track);
        let units = |samples: u64| (samples as f64 / sound.sample_rate as f64 * movie.timescale as f64).round() as u64;
        let start = (sound.start_time * movie.timescale as f64).round() as u64;
        let priming = change.encoder.map_or(0, |wish| wish.codec.priming());
        let mut edits = vec![(start, -1), (units(sound.samples).max(1), priming as i64)];
        edits.retain(|edit| edit.0 > 0);
        if start == 0 && priming == 0 {
            // The media is the sound, and its clock is finer than that of the movie.
            edits.clear();
        }
        let Rates { buffer, greatest, average } = track.rates;
        let rates = Rates { buffer, greatest, average };
        let (entry, groups) = match &track.entry {
            Entry::Aac(config) => {
                let entry = compose::aac_entry(config, sound.sample_rate, sound.channels, rates, is_for_quicktime)?;
                (entry, compose::aac_roll(track.made.samples.count() as u32)?)
            }
            Entry::Other(entry) => (entry.clone(), Vec::new()),
        };
        tracks.push(NewTrack {
            place: Place::Of(sound.stream_index),
            entry,
            timescale: sound.sample_rate,
            groups,
            samples: track.made.samples.clone(),
            edits,
        });
    }
    let drawn = pictures.as_ref().zip(drawn.as_ref());
    if let Some((pictures, encoded)) = drawn {
        let (track, left_out) = pictures.new_track(encoded, is_for_quicktime)?;
        not_carried_over.extend(left_out);
        tracks.push(track);
    }
    if let (Some(text), Some(made), Some((_, language))) = (&text, &shown, &request.subtitles) {
        tracks.push(NewTrack {
            place: Place::Subtitles { language: *language, area: text.area },
            entry: text.look.entry(),
            timescale: 1000,
            groups: Vec::new(),
            samples: made.samples.clone(),
            edits: Vec::new(),
        });
    }
    let composed = compose::compose(movie, Input::open(&file.path)?, &tracks, resize.as_ref(), is_for_quicktime)?;
    let left_out = composed.left_out;
    let composed = [composed.movie];

    let replaced: Vec<usize> = encoded.map(|sound| sound.1.stream_index).into_iter().chain(drawn.map(|drawn| drawn.0.track)).collect();
    let last = composed[0].tracks.len() - 1;
    let mut check = |name: &str, expected: String, actual: String| {
        checks.push(Check { name: name.to_string(), ok: expected == actual, expected, actual });
    };
    let (others, same) = compose::unchanged(movie, &composed[0], |index| replaced.contains(&index));
    check("copied_tracks", others.to_string(), same.to_string());
    if let Some((_, sound, track)) = encoded {
        let again = sound_of(&composed[0], sound.track)?;
        check("sound.samples", sound.samples.to_string(), again.samples.to_string());
        let units = |sound: &Sound| (sound.start_time * movie.timescale as f64).round().to_string();
        check("sound.start_time", units(sound), units(&again));
        if matches!(track.entry, Entry::Other(_)) {
            // That the file describes the samples rightly shows only if it is decoded.
            let mut played = Played::new(again.channels);
            again.decode(|samples| {
                played.push(&borrowed(samples));
                Ok(())
            })?;
            check("sound.played_digest", track.played.clone(), played.finish());
        }
        check("sound.payload_digest", track.made.digest.clone(), read_back(&composed[0], sound.stream_index)?);
    }
    if let Some((pictures, encoded)) = drawn {
        pictures.check(&composed[0], encoded, &mut check)?;
    } else if let Some(pictures) = &pictures {
        pictures.check_orientation(&composed[0], &mut check);
    }
    if let Some(made) = &shown {
        check("subtitles.payload_digest", made.digest.clone(), read_back(&composed[0], last)?);
    }
    if let Some(text) = &text {
        let place = |area: Area| format!("{:.1} x {:.1} at {:.1}, {:.1}", area.width, area.height, area.x, area.y);
        let area = compose::picture_area(&composed[0], last);
        checks.push(Check {
            name: "subtitles.place".to_string(),
            ok: area.is_some_and(|area| compose::is_same_area(area, text.area)),
            expected: place(text.area),
            actual: area.map_or("nowhere".to_string(), place),
        });
        checks.push(text.check(&composed[0], last)?);
    }
    let mut checks = passed(checks)?;

    let mut written = mux::write(&plan(&composed), &options.output, options.overwrite)?;
    checks.append(&mut written.checks);
    written.checks = checks;
    not_carried_over.extend(left_out);
    not_carried_over.append(&mut written.not_carried_over);
    written.not_carried_over = not_carried_over;

    let subtitles = text.as_ref().zip(request.subtitles.as_ref()).map(|(text, (path, language))| Section {
        name: "subtitles",
        element: "subtitles",
        fields: vec![
            ("path", path.as_str().into()),
            ("syntax", text.file.syntax.into()),
            ("language", String::from_utf8_lossy(language).as_ref().into()),
            ("enabled", compose::is_enabled(&composed[0], last).into()),
            ("cues", text.file.cues.len().into()),
            ("left_out", text.file.left_out.into()),
            ("shortened", text.file.cues.iter().filter(|cue| cue.end > text.end + 1).count().into()),
            ("markup_removed", text.file.markup_removed.into()),
        ],
        row_per_field: false,
    });
    let texts = pictures.as_ref().and_then(|pictures| pictures.drawing.as_ref()).map(|drawing| drawing.section());
    let pictures = pictures.as_ref().map(|pictures| pictures.section(drawn.map(|drawn| drawn.1)));
    let sections = change.as_ref().map(|change| sound_section(change, new_level));
    let sections = sections.into_iter().chain(pictures).chain(texts).chain(subtitles);
    let mut report = Report::new("convert", options, &inputs, sections, written);
    let added = text.is_some() as usize;
    report.add_to_streams("action", (0..=last).map(|index| match index {
        _ if replaced.contains(&index) => "encoded".into(),
        _ if index + added > last => "added".into(),
        _ => "copied".into(),
    }));
    drop(composed);
    drop(plain);
    drop(ordinary);
    Ok(report)
}

/// What the report states about the sound.
fn sound_section(change: &Change, new: Option<&SoundTrack>) -> Section {
    let decibels = |value: Option<f64>| match value.filter(|value| value.is_finite()) {
        Some(value) => Value::Plain(format!("{:.2}", (value * 100.0).round() / 100.0 + 0.0)),
        None => Value::Nothing,
    };
    let output = new.map_or(&change.level, |new| &new.level);
    let input = change.sound.input.as_ref().unwrap_or(&change.level);
    let is_encoded = change.encoder.is_some();
    let seconds = change.limited.samples as f64 / change.sound.sample_rate as f64;
    let reason = "the sound is as requested already, so encoding would only cost quality";
    let wish = change.encoder.as_ref();
    Section {
        name: "sound",
        element: "sound",
        fields: vec![
            ("track", change.sound.track.into()),
            ("action", if is_encoded { "encoded" } else { "copied" }.into()),
            ("reason", if is_encoded { Value::Nothing } else { reason.into() }),
            ("input_lufs", decibels(input.integrated_lufs)),
            ("input_true_peak_dbtp", decibels(input.true_peak_dbtp)),
            ("gain_db", decibels(Some(if is_encoded { change.shape.gain } else { 0.0 }))),
            ("limiter_db", decibels(change.shape.ceiling.map(|_| change.limited.reduction))),
            ("limited_seconds", change.shape.ceiling.map_or(Value::Nothing, |_| Value::Plain(format!("{seconds:.3}")))),
            ("output_lufs", decibels(output.integrated_lufs)),
            ("output_true_peak_dbtp", decibels(output.true_peak_dbtp)),
            ("samples", change.sound.samples.into()),
            ("codec", wish.map_or(Value::Nothing, |wish| wish.codec.name().into())),
            ("lossless", wish.map_or(Value::Nothing, |wish| is_lossless(change, wish).into())),
            ("clipped_samples", new.map_or(Value::Nothing, |new| Value::from(new.clipped))),
            ("bit_rate", wish.filter(|wish| wish.bit_rate > 0).map_or(Value::Nothing, |wish| Value::from(wish.bit_rate as u64))),
            ("average_bit_rate", new.map_or(Value::Nothing, |new| Value::from(new.rates.average as u64))),
            ("filters", change.sound.recipe.as_ref().map_or(Value::Nothing, |recipe| recipe.names().join(", ").into())),
        ],
        row_per_field: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The result, and how often the loudness was measured.
    fn solved(target: f64, first: f64, greatest: f64, loudness_at: impl Fn(f64) -> f64) -> (Solved, usize) {
        let mut count = 0;
        let found = solve(target, first, greatest, |gain| {
            assert!(gain <= greatest, "{gain}");
            count += 1;
            Ok(Some(loudness_at(gain)))
        });
        (found.unwrap(), count)
    }

    #[test]
    fn a_gain_is_found_if_there_is_one() {
        // The loudness rises less and less, and near the greatest gain faster again.
        let bent = |gain: f64| match gain {
            ..10.0 => gain - 30.0,
            10.0..19.7 => -20.0 + (gain - 10.0) * 0.5,
            _ => -15.15 + (gain - 19.7),
        };
        for step in 0..=1000 {
            let right = step as f64 / 50.0;
            let target = bent(right);
            let (found, count) = solved(target, target + 30.0, 20.0, bent);
            let Solved::Nearest(gain, loudness) = found else { panic!("{found:?} instead of {right}") };
            assert!((loudness.unwrap() - target).abs() <= CLOSE && loudness == Some(bent(gain)), "{gain} instead of {right}");
            assert!(count <= 7, "{count} for {right}");
        }
        assert!(matches!(solved(bent(20.0) + 0.09, 15.24, 20.0, bent).0, Solved::Nearest(20.0, _)));
        assert!(matches!(solved(bent(20.0) + 0.11, 15.26, 20.0, bent).0, Solved::Beyond(gain) if gain > 20.1));
    }

    #[test]
    fn the_nearest_gain_is_kept_if_the_loudness_leaps() {
        for leap in 1..100 {
            let at = leap as f64 / 10.0;
            // From 0.05 below the target to 0.3 above it.
            let leaping = |gain: f64| if gain < at { -20.05 + (gain - at) * 0.7 } else { -19.7 + (gain - at) * 0.7 };
            let (Solved::Nearest(gain, _), _) = solved(-20.0, 5.0, 50.0, leaping) else { panic!("{at}") };
            assert!((at - 0.07..at).contains(&gain), "{gain} instead of {at}");
        }
    }
}
