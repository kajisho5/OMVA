//! Filters for the sound of a movie: how a request names them, when they work, and a second
//! sound that is mixed in (filters specification).
//!
//! A filter never moves the sound against the pictures and never changes its length. What
//! an echo would add behind the end is left out.

use super::{Chain, Config, Format, Kind};
use crate::filters::recipe::{extra, length, listed_argument, listed_extra, of_filter, seconds, take, times, words, wrong};
use crate::filters;
use crate::input::Input;
use crate::math::from_decibels;
use crate::measure::wav::Pcm;
use crate::probe::{self, Kind as FileKind};
use crate::sound::Sound;
use crate::{json_escape, PErr, R};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::thread::Scope;

/// The filters that take one sound and return one of the same length with the same channels.
const ALONE: [&str; 33] = [
    "auto_gain",
    "chorus",
    "compressor",
    "declick",
    "declip",
    "deemphasis",
    "deesser",
    "delay",
    "dynamic",
    "echo",
    "excite",
    "fir",
    "flanger",
    "gate",
    "graphic",
    "headphones",
    "high_shelf",
    "highpass",
    "iir",
    "low_shelf",
    "lowpass",
    "multiband",
    "pan",
    "peak_eq",
    "phaser",
    "pitch",
    "soft_clip",
    "tremolo",
    "vibrato",
    "width",
    "fade_in",
    "fade_out",
    "mix",
];

/// A filter begins and ends within this time, so that nothing clicks.
const RAMP: f64 = 0.005;

/// Blocks of the second sound that wait for the first one.
const WAITING: usize = 4;

enum Work {
    Alone { name: &'static str, arguments: Vec<(String, String)>, milliseconds: Option<f64> },
    Fade { length: f64, is_out: bool },
    Mix { other: Other, gain: f64 },
}

struct Step {
    name: String,
    work: Work,
    from: f64,
    to: f64,
}

/// A second sound.
enum Other {
    Coded(Box<Sound>),
    Wav(Pcm<Input>),
}

impl Other {
    fn open(path: &str) -> R<Other> {
        let input = Input::open(path)?;
        if matches!(probe::kind(&input)?, FileKind::Wav) {
            let wav = Pcm::open(input, "convert")?;
            return Ok(Other::Wav(wav));
        }
        let sound = Sound::of_input(input, 1)?;
        sound.is_mono_or_stereo("convert")?;
        sound.check_times()?;
        Ok(Other::Coded(Box::new(sound)))
    }

    fn format(&self) -> (u32, usize) {
        match self {
            Other::Coded(sound) => (sound.sample_rate, sound.channels),
            Other::Wav(wav) => (wav.wav.sample_rate, wav.wav.channels as usize),
        }
    }

    /// Hand on the samples with this rate and as many channels, from the beginning of the
    /// sound on.
    fn decode(&self, to: Format, mut take: impl FnMut(Vec<f64>) -> R<()>) -> R<()> {
        let (rate, channels) = self.format();
        let filters = match rate == to.rate {
            true => Vec::new(),
            false => vec![Config::new("resample", &[("rate", &to.rate.to_string())])?],
        };
        let mut chain = Chain::new(rate, channels, filters)?;
        let mut hand_on = |samples: &[f64]| {
            take(match (channels, to.channels) {
                (1, 2) => samples.iter().flat_map(|&sample| [sample, sample]).collect(),
                (2, 1) => samples.as_chunks::<2>().0.iter().map(|[left, right]| (left + right) / 2.0).collect(),
                _ => samples.to_vec(),
            })
        };
        match self {
            Other::Coded(sound) => {
                sound.decode(|block| chain.push(&interleaved(block), &mut hand_on))?;
            }
            Other::Wav(wav) => {
                let scale = 1.0 / (1u64 << (wav.wav.bits_per_sample - 1)) as f64;
                for part in wav.parts() {
                    let samples: Vec<f64> = part?.iter().map(|&sample| sample as f64 * scale).collect();
                    chain.push(&samples, &mut hand_on)?;
                }
            }
        }
        chain.finish(&mut hand_on)
    }
}

fn interleaved(block: &[Vec<f32>]) -> Vec<f64> {
    (0..block.first().map_or(0, Vec::len)).flat_map(|i| block.iter().map(move |channel| channel[i] as f64)).collect()
}

fn spec_of(name: &str) -> &'static super::Spec {
    super::catalog().iter().find(|spec| spec.name == name).expect("a filter of the catalogue")
}

/// Whether the filter counts a time in samples, which a request states in milliseconds.
fn has_length(name: &str) -> bool {
    matches!(name, "echo" | "delay")
}

pub fn names() -> Vec<&'static str> {
    let mut names = ALONE.to_vec();
    names.sort_unstable();
    names
}

impl Step {
    fn read(text: &str) -> R<Step> {
        let (name, mut arguments) = words(text)?;
        let Some(&known) = ALONE.iter().find(|known| **known == name) else {
            return Err(wrong(format!("there is no filter {name:?} for sound; the filters are: {}", names().join(", "))));
        };
        let (from, to) = times(known, &mut arguments)?;
        let work = match known {
            "fade_in" | "fade_out" => {
                let length = length(known, &mut arguments)?;
                nothing_left(known, &arguments, &[])?;
                Work::Fade { length, is_out: known == "fade_out" }
            }
            "mix" => {
                let path = take(&mut arguments, "input");
                let path = path.ok_or_else(|| wrong("the filter mix needs the path of a file with sound: mix input=<path>".to_string()))?;
                let gain = match take(&mut arguments, "gain") {
                    Some(text) => text.parse::<f64>().ok().filter(|gain| gain.abs() <= 120.0).ok_or_else(|| wrong(format!("mix.gain = {text:?} must be a number of decibels from -120 to 120")))?,
                    None => 0.0,
                };
                nothing_left(known, &arguments, &["gain"])?;
                Work::Mix { other: Other::open(&path)?, gain: from_decibels(gain) }
            }
            _ => {
                let milliseconds = match has_length(known) {
                    true => {
                        let length = seconds(known, &mut arguments, "milliseconds")?.filter(|length| *length > 0.0);
                        Some(length.ok_or_else(|| wrong(format!("the filter {known} needs its time: {known} milliseconds=250")))?)
                    }
                    false => None,
                };
                let specification = spec_of(known);
                let is_open = |name: &str| specification.args.iter().any(|arg| arg.name == name) && !(has_length(known) && name == "frames");
                if let Some((wrong_one, _)) = arguments.iter().find(|(name, _)| !is_open(name)) {
                    let names = specification.args.iter().map(|arg| arg.name).filter(|name| is_open(name));
                    let names: Vec<&str> = names.chain(has_length(known).then_some("milliseconds")).chain(["from", "to"]).collect();
                    return Err(wrong(format!("the filter {known} has no argument {wrong_one:?}, but: {}", names.join(", "))));
                }
                Work::Alone { name: known, arguments, milliseconds }
            }
        };
        let step = Step { name, work, from, to };
        // So that a wrong value is found before anything is decoded. Which frequencies are
        // possible depends on the rate.
        step.config(192_000)?;
        Ok(step)
    }

    fn config(&self, rate: u32) -> R<Option<Config>> {
        let Work::Alone { name, arguments, milliseconds } = &self.work else { return Ok(None) };
        let frames = milliseconds.map(|time| ((time * rate as f64 / 1000.0).round().max(1.0) as u64).to_string());
        let given = arguments.iter().map(|(name, value)| (name.as_str(), value.as_str())).chain(frames.as_deref().map(|frames| ("frames", frames)));
        Config::new(name, &given.collect::<Vec<_>>()).map(Some).map_err(of_filter)
    }
}

fn nothing_left(filter: &str, arguments: &[(String, String)], own: &[&str]) -> R<()> {
    match arguments.first() {
        None => Ok(()),
        Some((argument, _)) => {
            let names: Vec<&str> = own.iter().chain(extra(filter)).copied().collect();
            Err(wrong(format!("the filter {filter} has no argument {argument:?}, but: {}", names.join(", "))))
        }
    }
}

/// What is to be done with the sound, in this order.
pub struct Recipe {
    steps: Vec<Step>,
}

impl Recipe {
    pub fn read(texts: &[&str]) -> R<Recipe> {
        if texts.len() > 64 {
            return Err(wrong(format!("{} filters are more than the 64 that are possible", texts.len())));
        }
        Ok(Recipe { steps: texts.iter().map(|text| Step::read(text)).collect::<R<_>>()? })
    }

    pub fn names(&self) -> Vec<String> {
        self.steps.iter().map(|step| step.name.clone()).collect()
    }

    /// Check the filters for the sound of a movie, which begins at `start` in seconds.
    pub fn check(&self, sound: &Sound, start: f64) -> R<()> {
        let end = start + sound.samples as f64 / sound.sample_rate as f64;
        for step in &self.steps {
            if step.from >= end || step.to <= start {
                let message = format!("the filter {} would work from {} s to {} s, but the sound goes from {start:.3} s to {end:.3} s", step.name, step.from, step.to);
                return Err(wrong(message));
            }
            let frame = |time: f64| ((time.clamp(start, end) - start) * sound.sample_rate as f64).ceil();
            if frame(step.from) >= frame(step.to) {
                return Err(wrong(format!("the filter {} would change nothing, because no sample lies between {} s and {} s", step.name, step.from, step.to)));
            }
            if let Work::Fade { length, is_out: false } = step.work {
                if step.from + length > end {
                    return Err(wrong(format!("the filter {} would last until {} s, but the sound ends at {end:.3} s", step.name, step.from + length)));
                }
            }
            if let Work::Fade { length, is_out: true } = step.work {
                if length > step.to.min(end) {
                    return Err(wrong(format!("the filter {} lasts {length} s, but ends {:.3} s behind the beginning", step.name, step.to.min(end))));
                }
            }
            if let Some(config) = step.config(sound.sample_rate)? {
                let chain = Chain::new(sound.sample_rate, sound.channels, vec![config]).map_err(of_filter)?;
                let needs_two = matches!(step.name.as_str(), "headphones" | "pan" | "width") && sound.channels < 2;
                if needs_two || chain.output() != Format::new(sound.sample_rate, sound.channels)? {
                    return Err(wrong(format!("the filter {} needs two channels, but the sound has {}", step.name, sound.channels)));
                }
            }
        }
        Ok(())
    }

    /// Decode `sound` with all filters. `sink` gets as many samples as without them.
    pub fn decode(&self, sound: &Sound, start: f64, mut sink: impl FnMut(&[Vec<f32>]) -> R<()>) -> R<()> {
        let format = Format::new(sound.sample_rate, sound.channels)?;
        std::thread::scope(|scope| {
            let mut running = self.steps.iter().map(|step| Running::new(step, format, sound, start, scope)).collect::<R<Vec<_>>>()?;
            let mut planes = vec![Vec::new(); format.channels];
            let mut hand_on = |samples: &[f64]| {
                for (channel, plane) in planes.iter_mut().enumerate() {
                    plane.clear();
                    plane.extend(samples.iter().skip(channel).step_by(format.channels).map(|&sample| sample as f32));
                }
                if samples.is_empty() { Ok(()) } else { sink(&planes) }
            };
            sound.decode(|block| {
                let mut samples = interleaved(block);
                for step in &mut running {
                    samples = step.push(samples)?;
                }
                hand_on(&samples)
            })?;
            for first in 0..running.len() {
                let mut samples = running[first].finish()?;
                for step in &mut running[first + 1..] {
                    samples = step.push(samples)?;
                }
                hand_on(&samples)?;
            }
            Ok(())
        })
    }
}

enum Engine {
    Chain(Box<Chain>),
    /// The gain at a time: 0 at the first place and 1 at the second.
    Ramp(f64, f64),
    /// `skipped` samples of the second sound would be heard before the sound of the movie
    /// begins.
    Mix { blocks: Receiver<R<Vec<f64>>>, block: std::vec::IntoIter<f64>, gain: f64, is_over: bool, skipped: usize },
}

/// A filter at work.
struct Running<'a> {
    step: &'a Step,
    engine: Engine,
    format: Format,
    start: f64,
    /// The frames that were handed on.
    position: u64,
    /// The samples whose filtered ones have not come yet.
    waiting: Vec<f64>,
    /// For a filter that refuses samples from a certain value on: the greatest one that it
    /// takes. It gets nothing else where it does not work.
    most: Option<f64>,
}

impl<'a> Running<'a> {
    fn new<'s>(step: &'a Step, format: Format, sound: &Sound, start: f64, scope: &'s Scope<'s, '_>) -> R<Running<'a>>
    where
        'a: 's,
    {
        let end = start + sound.samples as f64 / sound.sample_rate as f64;
        let engine = match &step.work {
            Work::Alone { .. } => {
                let config = step.config(format.rate)?.ok_or_else(|| wrong(format!("the filter {} has no arguments", step.name)))?;
                Engine::Chain(Box::new(Chain::new(format.rate, format.channels, vec![config]).map_err(of_filter)?))
            }
            Work::Fade { length, is_out: false } => Engine::Ramp(step.from, step.from + length),
            Work::Fade { length, is_out: true } => Engine::Ramp(step.to.min(end), step.to.min(end) - length),
            Work::Mix { other, gain } => {
                let (sender, blocks) = sync_channel(WAITING);
                let started = std::thread::Builder::new().spawn_scoped(scope, move || send(other, format, &sender));
                started.map_err(|e| PErr::new("io_error", "backend_failure", format!("no thread for the second sound: {e}")))?;
                let skipped = ((start - step.from).max(0.0) * format.rate as f64).round() as usize * format.channels;
                Engine::Mix { blocks, block: Vec::new().into_iter(), gain: *gain, is_over: false, skipped }
            }
        };
        let most = step.config(format.rate)?.filter(|config| config.name == "declip").map(|config| config.f("limit") * (1.0 - 1e-9));
        Ok(Running { step, engine, format, start, position: 0, waiting: Vec::new(), most })
    }

    fn time(&self, frame: usize) -> f64 {
        self.start + (self.position + frame as u64) as f64 / self.format.rate as f64
    }

    /// How much of the filter is heard at a time.
    fn share(&self, time: f64) -> f64 {
        let Step { from, to, .. } = self.step;
        let begin = if *from > 0.0 { (time - from) / RAMP } else { 1.0 };
        let end = if to.is_finite() { (to - time) / RAMP } else { 1.0 };
        begin.min(end).clamp(0.0, 1.0)
    }

    fn push(&mut self, mut samples: Vec<f64>) -> R<Vec<f64>> {
        let channels = self.format.channels;
        let count = samples.len() / channels;
        let ahead = self.waiting.len() / channels;
        if let Some(most) = self.most {
            self.waiting.extend_from_slice(&samples);
            for frame in 0..count {
                if !(self.step.from..self.step.to).contains(&self.time(ahead + frame)) {
                    samples[frame * channels..][..channels].iter_mut().for_each(|sample| *sample = sample.clamp(-most, most));
                }
            }
        }
        match &mut self.engine {
            Engine::Chain(chain) => {
                if self.most.is_none() {
                    self.waiting.extend_from_slice(&samples);
                }
                let mut filtered = Vec::with_capacity(samples.len());
                chain.push(&samples, &mut |part| {
                    filtered.extend_from_slice(part);
                    Ok(())
                })?;
                return Ok(self.mixed(filtered));
            }
            &mut Engine::Ramp(none, all) => {
                for frame in 0..count {
                    let gain = ((self.time(frame) - none) / (all - none)).clamp(0.0, 1.0);
                    samples[frame * channels..][..channels].iter_mut().for_each(|sample| *sample *= gain);
                }
            }
            Engine::Mix { .. } => {
                for frame in 0..count {
                    let time = self.time(frame);
                    // The second sound begins with its first sample.
                    if time < self.step.from {
                        continue;
                    }
                    let share = if self.step.to.is_finite() { ((self.step.to - time) / RAMP).clamp(0.0, 1.0) } else { 1.0 };
                    for sample in &mut samples[frame * channels..][..channels] {
                        *sample += self.engine.next()? * share;
                    }
                }
            }
        }
        self.position += count as u64;
        Ok(samples)
    }

    fn finish(&mut self) -> R<Vec<f64>> {
        let Engine::Chain(chain) = &mut self.engine else { return Ok(Vec::new()) };
        let mut filtered = Vec::new();
        chain.finish(&mut |part| {
            filtered.extend_from_slice(part);
            Ok(())
        })?;
        // What comes behind the end of the sound has no place in the movie.
        if filtered.len() < self.waiting.len() {
            return Err(PErr::new("verification_failed", "mismatch", format!("the filter {} has returned fewer samples than it got", self.step.name)));
        }
        filtered.truncate(self.waiting.len());
        Ok(self.mixed(filtered))
    }

    /// The filtered samples where the filter works, and the others elsewhere.
    fn mixed(&mut self, mut filtered: Vec<f64>) -> Vec<f64> {
        let channels = self.format.channels;
        filtered.truncate(self.waiting.len());
        for (frame, values) in filtered.chunks_exact_mut(channels).enumerate() {
            let share = self.share(self.time(frame));
            if share < 1.0 {
                for (value, &was) in values.iter_mut().zip(&self.waiting[frame * channels..]) {
                    *value = was + share * (*value - was);
                }
            }
        }
        self.waiting.drain(..filtered.len());
        self.position += (filtered.len() / channels) as u64;
        filtered
    }
}

impl Engine {
    /// The next sample of the second sound, and silence behind its end.
    fn next(&mut self) -> R<f64> {
        let Engine::Mix { blocks, block, gain, is_over, skipped } = self else { return Ok(0.0) };
        loop {
            if *skipped > 0 && block.len() > 0 {
                let count = (*skipped).min(block.len());
                block.nth(count - 1);
                *skipped -= count;
            }
            if let Some(sample) = block.next() {
                return Ok(sample * *gain);
            }
            if *is_over {
                return Ok(0.0);
            }
            match blocks.recv() {
                Ok(next) => *block = next?.into_iter(),
                Err(_) => *is_over = true,
            }
        }
    }
}

/// Decode the second sound for as long as somebody listens.
fn send(other: &Other, format: Format, sender: &SyncSender<R<Vec<f64>>>) {
    let mut is_heard = true;
    let result = other.decode(format, |block| {
        is_heard = sender.send(Ok(block)).is_ok();
        if is_heard { Ok(()) } else { Err(wrong("nobody listens".to_string())) }
    });
    if let (Err(error), true) = (result, is_heard) {
        // If the other side has ended meanwhile, it has an error of its own.
        let _ = sender.send(Err(error));
    }
}

/// All filters for sound with their arguments.
pub fn listed() -> Vec<String> {
    let filters = names().into_iter().map(|name| {
        let (description, own) = match name {
            "fade_in" => ("Come out of silence within the given length, from the time `from` on", &[][..]),
            "fade_out" => ("Go into silence within the given length, which ends at the time `to` or with the sound", &[][..]),
            "mix" => ("Add the sound of another file, which begins at the time `from` and ends with the movie", &[][..]),
            _ => (spec_of(name).description, &spec_of(name).args[..]),
        };
        let mut arguments: Vec<String> = own.iter().filter(|arg| !(has_length(name) && arg.name == "frames")).map(|arg| {
            let kind = match arg.kind {
                Kind::Integer { min, max, default } => filters::Kind::Integer { min, max, default },
                Kind::Real { min, max, default } => filters::Kind::Real { min, max, default },
                Kind::Choice { options, default } => filters::Kind::Choice { options, default },
                Kind::Text { format, default } => filters::Kind::Text { format, default },
            };
            listed_argument(arg.name, &filters::Arg { name: arg.name, kind, unit: arg.unit })
        }).collect();
        if has_length(name) {
            arguments.push(r#"{ "name": "milliseconds", "type": "number", "description": "required" }"#.to_string());
        }
        if name == "mix" {
            arguments.push(listed_argument("gain", &filters::Arg { name: "gain", kind: filters::Kind::Real { min: -120.0, max: 120.0, default: 0.0 }, unit: "dB" }));
        }
        arguments.extend(listed_extra(name));
        format!("    {{ \"name\": \"{name}\", \"description\": \"{}\", \"arguments\": [\n      {}\n    ] }}", json_escape(description), arguments.join(",\n      "))
    });
    filters.collect()
}
