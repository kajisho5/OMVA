//! convert: writes an MP4 or MOV file with changes, of which this version knows
//! two: another volume, and subtitles. Everything else is copied.
//! Specification: docs/convert-spec.md.

use omva::aac::encode::{Encoded, Encoder, Request as Wish, Settings, PRIMING};
use omva::digest::Digest;
use omva::input::{read_file, Input};
use omva::math::from_decibels;
use omva::measure::loudness::{Measurement, Meter};
use omva::movie::{Movie, Sample, Samples};
use omva::mux::compose::{self, Area, NewTrack, Place, Rates};
use omva::mux::{self, passed, Check, Names, Options, Plan, Report, Section, Value};
use omva::output::{differs_from, write_failed, Temporary};
use omva::sound::Sound;
use omva::subtitles::{self, read_sample, Changes, Look, Subtitles};
use omva::{unsupported, PErr, R};
use std::fs::File;
use std::io::{BufWriter, Write};

#[path = "writer.rs"]
mod writer;

/// The result may differ from the target by so many LU, and a smaller gain is
/// not worth encoding the sound again.
const TOLERANCE: f64 = 0.1;

/// So many times the sound is encoded again to reach the target. White noise with
/// few bits needs more than one, because its loudness follows the gain in leaps.
const ATTEMPTS: usize = 8;

/// Results up to so many LUFS are not compared more closely.
const FAINT: f64 = -60.0;

/// The samples per channel of a frame of AAC.
const FRAME: usize = omva::aac::FRAME;

fn main() {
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
            "--track",
            "--sound-bit-rate",
            "--subtitles",
            "--language",
        ],
        arguments: "[--format json|xml|csv] [--faststart | --no-faststart] [--overwrite] <input> --output <path> \
                    [--loudness <LUFS> | --gain <dB>] [--true-peak <dBTP>] [--track <n>] [--sound-bit-rate <bits/s>] \
                    [--subtitles <path> [--language <code>]]",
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
    /// The number of the track among those with sound, from 1.
    track: usize,
    bit_rate: Option<u32>,
}

struct Request {
    sound: Option<Wanted>,
    /// The path of a file and its language.
    subtitles: Option<(String, [u8; 3])>,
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
        let track = options.value("--track", |value| value.parse().ok())?;
        let bit_rate = options.value("--sound-bit-rate", |value| value.parse().ok())?;
        let is_about_sound = true_peak.is_some() || track.is_some() || bit_rate.is_some();
        let subtitles = options.value("--subtitles", |path| Some(path.to_string()))?;
        let language = options.value("--language", language)?;
        if volume.is_none() && (is_about_sound || subtitles.is_none()) || subtitles.is_none() && language.is_some() {
            return None;
        }
        Some(Request {
            sound: volume.map(|volume| Wanted { volume, true_peak, track: track.unwrap_or(1), bit_rate }),
            subtitles: subtitles.map(|path| (path, language.unwrap_or(*b"und"))),
        })
    }

    fn check_numbers(&self) -> R<()> {
        let refuse = |message: &str| Err(PErr::new("invalid_argument", "invalid_range", message));
        let Some(Wanted { volume: Volume::Loudness(value) | Volume::Gain(value), true_peak, .. }) = &self.sound else {
            return Ok(());
        };
        if !value.is_finite() {
            return refuse("--loudness and --gain must be finite numbers");
        }
        if true_peak.is_some_and(|peak| !(peak.is_finite() && peak <= 0.0)) {
            return refuse("--true-peak must be a finite number and at most 0");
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

fn measure(sound: &Sound) -> R<Measurement> {
    let mut level = Level::new(sound);
    sound.decode(|samples| {
        level.push(&borrowed(samples));
        Ok(())
    })?;
    Ok(level.meter.finish())
}

/// The gain in decibels that fulfils the request.
fn choose_gain(wanted: &Wanted, sound: &Measurement) -> R<f64> {
    let gain = match wanted.volume {
        Volume::Gain(gain) => gain,
        // Nothing is worth a second encoding if the target is reached already.
        Volume::Loudness(target) if sound.integrated_lufs.is_some_and(|is| (is - target).abs() <= TOLERANCE) => 0.0,
        Volume::Loudness(target) => sound.gain_to(target).ok_or_else(|| {
            let reason = sound.note.as_deref().unwrap_or("it is not measurable");
            unreachable(format!("the loudness cannot be changed to {target:.2} LUFS because the sound has none: {reason}"))
        })?,
    };
    check_peak(wanted, sound, gain)?;
    Ok(gain)
}

/// Refuse a gain with which the sound would become too loud for its peaks.
fn check_peak(wanted: &Wanted, sound: &Measurement, gain: f64) -> R<()> {
    let (name, unit, peak, limit) = match wanted.true_peak {
        Some(limit) => ("true peak", "dBTP", sound.true_peak_dbtp, limit),
        // What is beyond full scale already can stay there.
        None => ("sample peak", "dBFS", sound.sample_peak_dbfs, sound.sample_peak_dbfs.map_or(0.0, |peak| peak.max(0.0))),
    };
    let Some(peak) = peak.filter(|peak| peak.is_finite() && peak + gain > limit) else { return Ok(()) };
    // Rounded down, so that it is possible as it is stated.
    let greatest = ((limit - peak) * 100.0).floor() / 100.0;
    let result = sound.loudness_with(greatest).map_or(String::new(), |loudness| format!(", which gives {loudness:.2} LUFS"));
    Err(unreachable(format!(
        "a gain of {gain:.2} dB would raise the {name} from {peak:.2} to {:.2} {unit}, above {limit:.2}; the greatest \
         possible gain is {greatest:.2} dB{result}",
        peak + gain
    )))
}

// ===================== New samples =====================

/// The file for the samples of new tracks.
struct Data<'a> {
    file: BufWriter<&'a File>,
    length: u64,
}

/// The samples of a track that is being written, and a digest of them and of
/// their sizes.
struct Making {
    samples: Samples,
    digest: Digest,
}

impl Making {
    fn new() -> Making {
        Making { samples: Samples::default(), digest: Digest::new() }
    }

    fn finish(self) -> Made {
        Made { samples: self.samples, digest: self.digest.finish() }
    }
}

/// All new samples of a track.
struct Made {
    samples: Samples,
    digest: String,
}

fn digest_sample(digest: &mut Digest, bytes: &[u8]) {
    digest.update(&(bytes.len() as u64).to_be_bytes());
    digest.update(bytes);
}

impl Data<'_> {
    fn add(&mut self, made: &mut Making, bytes: &[u8], duration: u32) -> R<()> {
        let size = u32::try_from(bytes.len()).map_err(|_| unsupported("unsupported_format", "a sample is too large"))?;
        let sample = Sample { offset: self.length, size, time: 0, duration, shift: 0, sync: true, depends: 0, entry: 0 };
        made.samples.push(1, &sample);
        digest_sample(&mut made.digest, bytes);
        self.length += bytes.len() as u64;
        self.file.write_all(bytes).map_err(write_failed)
    }
}

/// A track of a movie read back: the digest that [`Data::add`] formed of it.
fn read_back(movie: &Movie, track: usize) -> R<String> {
    let (mut digest, mut bytes) = (Digest::new(), Vec::new());
    for sample in movie.tracks[track].samples.iter() {
        bytes.resize(sample.size as usize, 0);
        movie.read(sample.offset, &mut bytes)?;
        digest_sample(&mut digest, &bytes);
    }
    Ok(digest.finish())
}

// ===================== The sound track =====================

/// A new track with sound.
struct SoundTrack {
    made: Made,
    /// What a decoder plays of it.
    level: Measurement,
    rates: Rates,
}

/// Collects frames, and measures what a decoder plays for them.
struct Frames<'a, 'b> {
    data: &'a mut Data<'b>,
    made: Making,
    level: Level,
    /// How many samples of each channel come before the sound, and how many of
    /// it are left.
    priming: usize,
    left: u64,
}

impl Frames<'_, '_> {
    fn take(&mut self, frames: Vec<Encoded>) -> R<()> {
        for frame in frames {
            self.data.add(&mut self.made, &frame.data, FRAME as u32)?;
            let first = self.priming.min(FRAME);
            let count = self.left.min((FRAME - first) as u64);
            let played: Vec<&[f32]> = frame.played.iter().map(|samples| &samples[first..first + count as usize]).collect();
            self.level.push(&played);
            self.priming -= first;
            self.left -= count;
        }
        Ok(())
    }
}

/// What the sample entry states about the sizes of the frames.
fn rates(samples: &Samples, sound: &Sound) -> Rates {
    let bits = |bytes: u64| u32::try_from(bytes * 8).unwrap_or(u32::MAX);
    let sizes: Vec<u64> = samples.sizes().from(0).map(u64::from).collect();
    // As many frames as begin within a second.
    let second = (sound.sample_rate as usize).div_ceil(FRAME).min(sizes.len());
    let mut sum: u64 = sizes[..second].iter().sum();
    let mut greatest = sum;
    for (next, first) in sizes[second..].iter().zip(&sizes) {
        sum = sum + next - first;
        greatest = greatest.max(sum);
    }
    let average = sizes.iter().sum::<u64>() * sound.sample_rate as u64 / samples.length().max(1) as u64;
    Rates { buffer: 6144 / 8 * sound.channels as u32, greatest: bits(greatest), average: bits(average) }
}

/// Encode the sound with this gain in decibels.
fn encode(sound: &Sound, settings: &Settings, gain: f64, data: &mut Data) -> R<SoundTrack> {
    let factor = from_decibels(gain);
    let mut encoder = Encoder::new(settings);
    let mut frames = Frames { data, made: Making::new(), level: Level::new(sound), priming: PRIMING, left: sound.samples };
    let mut gained = vec![Vec::new(); sound.channels];
    let mut count = 0;
    sound.decode(|samples| {
        for (gained, samples) in gained.iter_mut().zip(samples) {
            gained.clear();
            gained.extend(samples.iter().map(|&sample| (sample as f64 * factor) as f32));
        }
        count += samples[0].len() as u64;
        frames.take(encoder.push(&borrowed(&gained))?)
    })?;
    frames.take(encoder.finish()?)?;
    if count != sound.samples || frames.left > 0 {
        return Err(PErr::new("verification_failed", "mismatch", "the sound does not have as many samples as the file states"));
    }
    let (mut made, level) = (frames.made.finish(), frames.level);
    // The media ends with the sound, within its last frame.
    let behind = made.samples.length() - (PRIMING as u64 + sound.samples) as i64;
    made.samples.lengthen(-behind).ok_or_else(|| unsupported("unsupported_format", "the sound is too long"))?;
    let rates = rates(&made.samples, sound);
    Ok(SoundTrack { made, level: level.meter.finish(), rates })
}

/// Encode the sound with the gain of `change`. If encoding changes the loudness
/// too much, as the noise of a low bit rate can, again with other gains. `change`
/// states the last one then.
fn encode_to(expected: Option<f64>, wanted: &Wanted, change: &mut Change, settings: &Settings, data: &mut Data) -> R<SoundTrack> {
    let mut track = encode(&change.sound, settings, change.gain, data)?;
    for _ in 0..ATTEMPTS {
        let actual = track.level.integrated_lufs;
        let Some((expected, actual)) = expected.zip(actual).filter(|_| !is_near(expected, actual)) else { break };
        let gain = change.gain + expected - actual;
        check_peak(wanted, &change.level, gain)?;
        change.gain = gain;
        // What was written before stays in the temporary file. Nothing refers to it.
        track = encode(&change.sound, settings, gain, data)?;
    }
    Ok(track)
}

/// Whether two values of the loudness count as the same.
fn is_near(a: Option<f64>, b: Option<f64>) -> bool {
    // Near the absolute gate at -70 LUFS the least difference decides whether a
    // part of the sound counts.
    let is_faint = |value: Option<f64>| value.is_none_or(|value| value <= FAINT);
    a.zip(b).is_some_and(|(a, b)| (a - b).abs() <= TOLERANCE) || is_faint(a) && is_faint(b)
}

/// Refuse a result that is not what was requested. `loudness` is what it was to
/// have.
fn check_level(level: &Measurement, loudness: Option<f64>, true_peak: Option<f64>) -> R<Vec<Check>> {
    let mut checks = Vec::new();
    let text = |value: Option<f64>| value.map_or("none".to_string(), |value| format!("{value:.2}"));
    let name = |name: &str| format!("sound.{name}");
    checks.push(Check {
        name: name("integrated_loudness"),
        expected: text(loudness),
        actual: text(level.integrated_lufs),
        ok: is_near(level.integrated_lufs, loudness),
    });
    if let Some(limit) = true_peak {
        let ok = level.true_peak_dbtp.is_none_or(|peak| peak <= limit);
        let (expected, actual) = (format!("at most {limit:.2}"), text(level.true_peak_dbtp));
        checks.push(Check { name: name("true_peak"), expected, actual, ok });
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

fn read_subtitles(path: &str, movie: &Movie) -> R<Text> {
    let file = subtitles::parse(&read_file(path)?)?;
    let video = movie.tracks.iter().position(|track| track.kind == "video");
    let picture = video.and_then(|track| compose::picture_area(movie, track));
    let picture = picture.ok_or_else(|| unsupported("no_video_track", "the file has no picture in which subtitles could be shown"))?;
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
            data.add(&mut made, &self.look.sample(&shown)?, duration)?;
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
    sound.check_times()?;
    Ok(sound)
}

/// The sound of the input, and what is to become of it.
struct Change {
    sound: Sound,
    level: Measurement,
    gain: f64,
    /// The bits per second, and the settings of the encoder. `None` if the
    /// sound is copied.
    encoder: Option<(u32, Settings)>,
}

/// The bits per second if none are requested (specification §4.4).
fn default_rate(movie: &Movie, sound: &Sound) -> u32 {
    let track = &movie.tracks[sound.stream_index];
    let (samples, channels) = (&track.samples, sound.channels as u64);
    let bits = samples.bytes(0..samples.count()) as u128 * 8 * track.timescale as u128;
    let average = (bits / samples.length().max(1) as u128).min(u32::MAX as u128) as u64;
    let most = 6144 * channels * sound.sample_rate as u64 / FRAME as u64;
    average.max(96_000 * channels).min(most) as u32
}

fn run(options: &Options, request: &Request) -> R<Report> {
    let path = request.subtitles.as_ref().map(|(path, _)| path);
    differs_from(&options.output, path.as_slice())?;
    options.check_output()?;
    request.check_numbers()?;
    let inputs = options.open(false, |_| true)?;
    let movie = &inputs[0];

    let sound = match &request.sound {
        Some(wanted) => {
            let sound = sound_of(movie, wanted.track)?;
            let bit_rate = wanted.bit_rate.unwrap_or_else(|| default_rate(movie, &sound));
            let settings = Wish { sample_rate: sound.sample_rate, channels: sound.channels, bit_rate };
            Some((wanted, sound, bit_rate, Settings::new(settings)?))
        }
        None => None,
    };
    let text = path.map(|path| read_subtitles(path, movie)).transpose()?;
    let mut change = match sound {
        Some((wanted, sound, bit_rate, settings)) => {
            let level = measure(&sound)?;
            let gain = choose_gain(wanted, &level)?;
            let is_below = wanted.true_peak.is_none_or(|limit| level.true_peak_dbtp.is_none_or(|peak| peak <= limit));
            let is_good = gain.abs() <= TOLERANCE && is_below && wanted.bit_rate.is_none();
            Some(Change { sound, level, gain, encoder: (!is_good).then_some((bit_rate, settings)) })
        }
        None => None,
    };

    let plan = |inputs| Plan { names: Names::Indexed, ..Plan::copy(inputs, options.faststart) };
    let is_changed = text.is_some() || change.as_ref().is_some_and(|change| change.encoder.is_some());
    if !is_changed {
        let written = mux::write(&plan(&inputs), &options.output, options.overwrite)?;
        let sections = change.map(|change| sound_section(&change, None));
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

    let mut checks = Vec::new();
    let file = Temporary::create(&options.output)?;
    let mut data = Data { file: BufWriter::with_capacity(1 << 20, &file.file), length: 0 };
    let mut encoded = None;
    if let (Some(change), Some(wanted)) = (&mut change, &request.sound) {
        if let Some((_, settings)) = change.encoder.clone() {
            let loudness = match wanted.volume {
                Volume::Loudness(target) => Some(target),
                Volume::Gain(gain) => change.level.loudness_with(gain),
            };
            let track = encode_to(loudness, wanted, change, &settings, &mut data)?;
            checks.extend(check_level(&track.level, loudness, wanted.true_peak)?);
            encoded = Some(track);
        }
    }
    let shown = text.as_ref().map(|text| text.write(&mut data)).transpose()?;
    data.file.flush().map_err(write_failed)?;
    drop(data);

    let mut tracks = Vec::new();
    let mut new_level = None;
    let encoded = change.as_ref().zip(encoded.as_ref()).map(|(change, track)| (change, &change.sound, track));
    if let Some((change, sound, track)) = encoded {
        new_level = Some((&track.level, track.rates.average));
        let units = |samples: u64| (samples as f64 / sound.sample_rate as f64 * movie.timescale as f64).round() as u64;
        let start = (sound.start_time * movie.timescale as f64).round() as u64;
        let mut edits = vec![(start, -1), (units(sound.samples).max(1), PRIMING as i64)];
        edits.retain(|edit| edit.0 > 0);
        let config = change.encoder.as_ref().map_or(Vec::new(), |(_, settings)| settings.config());
        let Rates { buffer, greatest, average } = track.rates;
        let rates = Rates { buffer, greatest, average };
        tracks.push(NewTrack {
            place: Place::Of(sound.stream_index),
            entry: compose::aac_entry(movie, &config, sound.sample_rate, sound.channels, rates)?,
            timescale: sound.sample_rate,
            groups: compose::aac_roll(track.made.samples.count() as u32)?,
            samples: track.made.samples.clone(),
            edits,
        });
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
    let composed = compose::compose(movie, Input::open(&file.path)?, &tracks)?;
    let left_out = composed.left_out;
    let composed = [composed.movie];

    let replaced = encoded.map(|(_, sound, _)| sound.stream_index);
    let last = composed[0].tracks.len() - 1;
    let mut check = |name: &str, expected: String, actual: String| {
        checks.push(Check { name: name.to_string(), ok: expected == actual, expected, actual });
    };
    let (others, same) = compose::unchanged(movie, &composed[0], |index| Some(index) == replaced);
    check("copied_tracks", others.to_string(), same.to_string());
    if let Some((_, sound, track)) = encoded {
        let again = sound_of(&composed[0], sound.track)?;
        check("sound.samples", sound.samples.to_string(), again.samples.to_string());
        let units = |sound: &Sound| (sound.start_time * movie.timescale as f64).round().to_string();
        check("sound.start_time", units(sound), units(&again));
        check("sound.payload_digest", track.made.digest.clone(), read_back(&composed[0], sound.stream_index)?);
    }
    if let Some(made) = &shown {
        check("subtitles.payload_digest", made.digest.clone(), read_back(&composed[0], last)?);
    }
    if let Some(text) = &text {
        let place = |area: Area| format!("{:.1} x {:.1} at {:.1}, {:.1}", area.width, area.height, area.x, area.y);
        let actual = compose::picture_area(&composed[0], last).map_or("nowhere".to_string(), place);
        check("subtitles.place", place(text.area), actual);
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
    let sections = change.as_ref().map(|change| sound_section(change, new_level)).into_iter().chain(subtitles);
    let mut report = Report::new("convert", options, &inputs, sections, written);
    let added = text.is_some() as usize;
    report.add_to_streams("action", (0..=last).map(|index| match index {
        _ if Some(index) == replaced => "encoded".into(),
        _ if index + added > last => "added".into(),
        _ => "copied".into(),
    }));
    drop(composed);
    drop(plain);
    drop(ordinary);
    Ok(report)
}

/// What the report states about the sound. `new` is what was measured of the
/// encoded sound, and its average rate.
fn sound_section(change: &Change, new: Option<(&Measurement, u32)>) -> Section {
    let decibels = |value: Option<f64>| match value.filter(|value| value.is_finite()) {
        Some(value) => Value::Plain(format!("{:.2}", (value * 100.0).round() / 100.0 + 0.0)),
        None => Value::Nothing,
    };
    let output = new.map_or(&change.level, |new| new.0);
    let is_encoded = change.encoder.is_some();
    let reason = "the volume is as requested already, so encoding would only cost quality";
    Section {
        name: "sound",
        element: "sound",
        fields: vec![
            ("track", change.sound.track.into()),
            ("action", if is_encoded { "encoded" } else { "copied" }.into()),
            ("reason", if is_encoded { Value::Nothing } else { reason.into() }),
            ("input_lufs", decibels(change.level.integrated_lufs)),
            ("input_true_peak_dbtp", decibels(change.level.true_peak_dbtp)),
            ("gain_db", decibels(Some(if is_encoded { change.gain } else { 0.0 }))),
            ("output_lufs", decibels(output.integrated_lufs)),
            ("output_true_peak_dbtp", decibels(output.true_peak_dbtp)),
            ("samples", change.sound.samples.into()),
            ("bit_rate", change.encoder.as_ref().map_or(Value::Nothing, |(rate, _)| Value::from(*rate as u64))),
            ("average_bit_rate", new.map_or(Value::Nothing, |new| Value::from(new.1 as u64))),
        ],
        row_per_field: false,
    }
}
