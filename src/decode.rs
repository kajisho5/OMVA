//! decode: writes the sound of a movie or of a file with sound into a WAV or a FLAC
//! file, with 16 bits, or with the bits that it has if nothing was lost.
//! Specification: docs/audio-decode-spec.md.

use omva::digest::Digest;
use omva::flac_encoder::Encoder;
use omva::input::{Input, Source};
use omva::measure::wav::is_rounded;
use omva::output::{differs_from, is_free, write_failed, Temporary};
use omva::probe::{self, plain, seconds, text, Fields};
use omva::sound::{interleave, quantized, Decoded, Sound};
use omva::{unsupported, wav, PErr, R};
use std::fs::File;
use std::io::{Read, Seek, Write};

#[path = "component.rs"]
mod component;

/// So many bytes of the finished file are read at once.
const RUN: u64 = 1 << 20;

// ===================== Writing =====================

/// So many samples of a channel are taken at once. The loops over them have a
/// fixed length and no branches, so that a processor can do several steps of
/// them together.
const PART: usize = 512;

/// Call a function that is made for a fixed number of channels.
macro_rules! with_channels {
    ($channels:expr, $function:ident($($argument:expr),*)) => {
        match $channels {
            1 => $function::<1>($($argument),*),
            2 => $function::<2>($($argument),*),
            3 => $function::<3>($($argument),*),
            4 => $function::<4>($($argument),*),
            5 => $function::<5>($($argument),*),
            6 => $function::<6>($($argument),*),
            other => unreachable!("decoded sound has one to six channels, not {other}"),
        }
    };
}

/// Hand the samples of a block, which has C channels, and their bytes in the
/// file to `each`, part by part. Behind the end of the block are zeros.
fn parts<const C: usize>(
    block: &[Vec<f32>],
    bytes: &mut [u8],
    mut each: impl FnMut([&[f32; PART]; C], &mut [[[u8; 2]; C]; PART]),
) {
    let (parts, rest) = bytes.as_chunks_mut::<2>().0.as_chunks_mut::<C>().0.as_chunks_mut::<PART>();
    for (n, frames) in parts.iter_mut().enumerate() {
        each(std::array::from_fn(|channel| &block[channel].as_chunks().0[n]), frames);
    }
    if !rest.is_empty() {
        let (mut samples, mut frames) = ([[0.0; PART]; C], [[[0; 2]; C]; PART]);
        for (samples, channel) in samples.iter_mut().zip(block) {
            samples[..rest.len()].copy_from_slice(channel.as_chunks::<PART>().1);
        }
        frames[..rest.len()].copy_from_slice(rest);
        each(samples.each_ref(), &mut frames);
        rest.copy_from_slice(&frames[..rest.len()]);
    }
}

/// Put the samples of a block into `bytes` as they lie in the file.
fn store<const C: usize>(block: &[Vec<f32>], bytes: &mut [u8]) {
    parts::<C>(block, bytes, |samples, frames| {
        let mut steps = [[0; PART]; C];
        for (steps, samples) in steps.iter_mut().zip(samples) {
            for i in 0..PART {
                steps[i] = quantized(samples[i]);
            }
        }
        for i in 0..PART {
            for channel in 0..C {
                frames[i][channel] = steps[channel][i].to_le_bytes();
            }
        }
    });
}

/// How many of the samples in `bytes` cannot have been written from those of
/// the block. What is not a finite number corresponds to nothing.
fn mismatched<const C: usize>(block: &[Vec<f32>], bytes: &mut [u8]) -> u64 {
    let mut count = 0;
    parts::<C>(block, bytes, |samples, frames| {
        for (channel, samples) in samples.into_iter().enumerate() {
            let mut right = 0u32;
            for i in 0..PART {
                let value = samples[i].clamp(-1.0, 1.0) as f64 * 32767.0;
                let is_right = is_rounded(value, i16::from_le_bytes(frames[i][channel]) as i32) & samples[i].is_finite();
                right = right.wrapping_add(is_right as u32);
            }
            count += PART as u64 - right as u64;
        }
    });
    count
}

/// The largest sample without its sign, and the sum of the squares.
fn level(samples: &[f32]) -> (f64, f64) {
    let (mut peaks, mut squares) = ([0.0f32; 4], [0.0f64; 4]);
    let (rows, rest) = samples.as_chunks::<4>();
    let mut last = [0.0; 4];
    last[..rest.len()].copy_from_slice(rest);
    for row in rows.iter().chain([&last]) {
        for i in 0..4 {
            let (size, sample) = (row[i].abs(), row[i] as f64);
            peaks[i] = if size > peaks[i] { size } else { peaks[i] };
            squares[i] += sample * sample;
        }
    }
    (peaks.into_iter().fold(0.0, f32::max) as f64, squares.iter().sum())
}

/// How the samples lie in the output.
#[derive(Clone, Copy)]
struct Form {
    /// The bits of a sample in the file, and how many of them count.
    bits: [u32; 2],
    /// The loudspeakers of the channels, if the header states them.
    mask: Option<u32>,
}

/// Which loudspeakers 1 to 8 channels are for if nothing is stated (RFC 9639,
/// §9.1.3), by the bits of a WAV file.
const USUAL: [u32; 8] = [0x4, 0x3, 0x7, 0x33, 0x37, 0x3F, 0x70F, 0x63F];

impl Form {
    fn of(sound: &Sound) -> Form {
        let valid = sound.bits.unwrap_or(16);
        let bits = [valid.next_multiple_of(8), valid];
        // A plain header is for one or two channels with up to 16 bits.
        let is_plain = sound.channels <= 2 && bits[0] <= 16 && bits[0] == bits[1] && sound.mask.is_none();
        let usual = USUAL.get(sound.channels.wrapping_sub(1)).copied().unwrap_or(0);
        Form { bits, mask: (!is_plain).then_some(sound.mask.unwrap_or(usual)) }
    }

    fn width(&self) -> usize {
        self.bits[0] as usize / 8
    }

    fn header(&self, sample_rate: u32, channels: usize, samples: u64) -> Vec<u8> {
        wav::header_with(sample_rate, channels as u16, self.bits.map(|bits| bits as u16), self.mask, samples)
    }

    /// The four bytes of a sample whose first ones are those in the file. Samples of
    /// 8 bits have no sign there.
    #[inline]
    fn stored(&self, sample: i32) -> [u8; 4] {
        let value = sample << (self.bits[0] - self.bits[1]);
        (value ^ if self.bits[0] == 8 { 1 << 7 } else { 0 }).to_le_bytes()
    }

    /// The sample whose bytes are in the file.
    #[inline]
    fn sample(&self, bytes: &[u8]) -> Option<i32> {
        let value = bytes.iter().rev().fold(0u32, |value, &byte| value << 8 | byte as u32);
        let value = if self.bits[0] == 8 { value as i64 - 128 } else { (value << (32 - self.bits[0])) as i32 as i64 >> (32 - self.bits[0]) };
        // The bits that do not count have to be 0.
        let unused = self.bits[0] - self.bits[1];
        (value & ((1 << unused) - 1) == 0).then_some((value >> unused) as i32)
    }
}

/// What the output has to be by what its input states.
struct Expected {
    sample_rate: Option<u32>,
    channels: Option<u32>,
    duration: f64,
    tolerance: f64,
    drift: f64,
    frames: u64,
    samples: u64,
}

/// The output while it is written.
struct Output {
    temporary: Temporary,
    /// Reads what has been written.
    reader: File,
    /// The length of the header.
    header: u64,
    form: Form,
    channels: usize,
    samples: u64,
    mismatched: u64,
    /// Of the bytes that have been compared.
    digest: Digest,
    peak: f64,
    /// The sum of the squares of all samples.
    squares: f64,
    /// The bytes of a block.
    bytes: Vec<u8>,
}

impl Output {
    fn create(path: &str, sample_rate: u32, channels: usize, samples: u64, form: Form) -> R<Output> {
        let mut temporary = Temporary::create(path)?;
        let mut header = form.header(sample_rate, channels, samples);
        temporary.file.write_all(&header).map_err(write_failed)?;
        let mut reader = File::open(&temporary.path).map_err(write_failed)?;
        reader.read_exact(&mut header).map_err(write_failed)?;
        Ok(Output {
            temporary,
            reader,
            header: header.len() as u64,
            form,
            channels,
            samples: 0,
            mismatched: 0,
            digest: Digest::new(),
            peak: 0.0,
            squares: 0.0,
            bytes: Vec::new(),
        })
    }

    fn write(&mut self, block: &[Vec<f32>]) -> R<()> {
        self.bytes.resize(2 * self.channels * block[0].len(), 0);
        with_channels!(self.channels, store(block, &mut self.bytes));
        self.temporary.file.write_all(&self.bytes).map_err(write_failed)?;
        for (peak, squares) in block.iter().map(|samples| level(samples)) {
            self.peak = self.peak.max(peak);
            self.squares += squares;
        }
        self.compare(block)
    }

    /// Read a block back, and compare it with the samples it was written from.
    fn compare(&mut self, block: &[Vec<f32>]) -> R<()> {
        // The bytes that were written must not be taken for those of the file.
        self.bytes.clear();
        self.bytes.resize(2 * self.channels * block[0].len(), 0);
        self.reader.read_exact(&mut self.bytes).map_err(write_failed)?;
        self.digest.update(&self.bytes);
        self.mismatched += with_channels!(self.channels, mismatched(block, &mut self.bytes));
        self.samples += block[0].len() as u64;
        Ok(())
    }

    /// Write a block of samples that are as they were before they were coded.
    fn write_exact(&mut self, block: &[Vec<i32>]) -> R<()> {
        let form = self.form;
        interleave(block, 0..block[0].len(), form.width(), &mut self.bytes, |sample| form.stored(sample));
        self.temporary.file.write_all(&self.bytes).map_err(write_failed)?;
        let scale = 1.0 / (1u64 << (form.bits[1] - 1)) as f64;
        for channel in block {
            let peak = channel.iter().map(|sample| sample.unsigned_abs()).max().unwrap_or(0);
            self.peak = self.peak.max(peak as f64 * scale);
            let values = channel.iter().map(|&sample| sample as f64 * scale);
            self.squares += values.map(|value| value * value).sum::<f64>();
        }
        match form.width() {
            1 => self.compare_exact::<1>(block),
            2 => self.compare_exact::<2>(block),
            3 => self.compare_exact::<3>(block),
            _ => self.compare_exact::<4>(block),
        }
    }

    /// Like [`Output::compare`], but no sample may be different.
    fn compare_exact<const WIDTH: usize>(&mut self, block: &[Vec<i32>]) -> R<()> {
        let form = self.form;
        self.bytes.clear();
        self.bytes.resize(WIDTH * self.channels * block[0].len(), 0);
        self.reader.read_exact(&mut self.bytes).map_err(write_failed)?;
        self.digest.update(&self.bytes);
        for (at, channel) in block.iter().enumerate() {
            let read = self.bytes.as_chunks::<WIDTH>().0.iter().skip(at).step_by(block.len());
            self.mismatched += read.zip(channel).map(|(bytes, &sample)| (form.sample(bytes) != Some(sample)) as u64).sum::<u64>();
        }
        self.samples += block[0].len() as u64;
        Ok(())
    }

    fn codec_name(&self) -> &'static str {
        ["pcm_u8", "pcm_s16le", "pcm_s24le", "pcm_s32le"][self.form.width() - 1]
    }

    /// The bytes of so many samples in every channel.
    fn sizes(&self, samples: u64) -> u64 {
        let length = (self.form.width() * self.channels) as u64 * samples;
        length + wav::padding(length).len() as u64
    }

    /// Open the finished file anew and check it.
    fn verify(&mut self, expected: &Expected, decoded: &Decoded) -> R<Vec<Check>> {
        let path = &self.temporary.path;
        let unreadable = |e: PErr| {
            PErr::new("verification_failed", "mismatch", format!("the finished file cannot be read: {}", e.message))
        };
        let output = probe::probe(path).map_err(unreadable)?;
        let file = Input::open(path).map_err(unreadable)?;
        let read = wav::read(&file).map_err(unreadable)?;
        let mut digest = Digest::new();
        for at in read.data.clone().step_by(RUN as usize) {
            digest.update(&file.bytes(at, RUN.min(read.data.end - at) as usize).map_err(unreadable)?);
        }

        let size = self.header + self.sizes(expected.samples);
        let compared = std::mem::replace(&mut self.digest, Digest::new()).finish();
        let mut checks = expected.stated(self.codec_name(), &output);
        checks.extend([
            Check::same("frames_decoded", Some(expected.frames), Some(decoded.frames)),
            Check::same("pcm_samples", Some(expected.samples), read.samples()),
            Check::same("output_size", Some(size), Some(file.length())),
            Check::same("mismatched_samples", Some(0), Some(self.mismatched)),
            Check::same("data_digest", Some(compared), Some(digest.finish())),
        ]);
        checks.extend(source_md5(decoded));
        Ok(checks)
    }
}

fn hexadecimal(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Without a match, decoding has already ended with an error.
fn source_md5(decoded: &Decoded) -> Option<Check> {
    let md5 = hexadecimal(&decoded.md5?);
    Some(Check::new("source_md5", md5.clone(), md5))
}

impl Expected {
    /// The checks of what the finished file states about itself.
    fn stated(&self, codec: &str, output: &probe::Report) -> Vec<Check> {
        let stream = output.streams.first().cloned().unwrap_or_default();
        let Expected { duration, tolerance, drift, .. } = *self;
        let mut checks = vec![
            Check::same("stream_count", Some(1), Some(output.streams.len())),
            Check::same("stream0.codec_type", Some("audio"), Some(stream.codec_type)),
            Check::same("stream0.codec_name", Some(codec), Some(&stream.codec_name)),
            Check::same("stream0.sample_rate", self.sample_rate, stream.sample_rate),
            Check::same("stream0.channels", self.channels, stream.channels),
        ];
        for (name, actual) in [("stream0.duration", stream.duration), ("format.duration", output.format.duration)] {
            checks.push(Check {
                ok: actual.is_some_and(|actual| (actual - duration).abs() <= tolerance),
                ..Check::new(name, format!("{duration:.6}"), actual.map_or(String::new(), |actual| format!("{actual:.6}")))
            });
        }
        checks.push(Check {
            ok: drift <= tolerance,
            ..Check::new("drift", format!("<= {tolerance:.6}"), format!("{drift:.6}"))
        });
        checks
    }
}

// ===================== FLAC =====================

/// A FLAC file while it is written. It is compared as a whole when it is finished: its
/// samples are decoded again, and have to have the checksum of those that were written.
struct Lossless {
    temporary: Temporary,
    encoder: Encoder,
    bits: u32,
    mask: Option<u32>,
    sizes: u64,
    peak: f64,
    squares: f64,
    bytes: Vec<u8>,
}

impl Lossless {
    fn create(path: &str, sound: &Sound) -> R<Lossless> {
        let bits = sound.bits.unwrap_or(16);
        let (channels, depth) = (sound.channels.try_into().unwrap_or(u8::MAX), bits.try_into().unwrap_or(u8::MAX));
        // FLAC has the usual loudspeakers for each number of channels.
        let usual = USUAL.get(sound.channels.wrapping_sub(1)).copied();
        let mask = sound.mask.filter(|&mask| Some(mask) != usual);
        let encoder = Encoder::new(sound.sample_rate, channels, depth, sound.samples, mask)?;
        let mut temporary = Temporary::create(path)?;
        let head = encoder.head();
        temporary.file.write_all(&head).map_err(write_failed)?;
        Ok(Lossless { temporary, encoder, bits, mask, sizes: head.len() as u64, peak: 0.0, squares: 0.0, bytes: Vec::new() })
    }

    fn write(&mut self, block: &[Vec<i32>]) -> R<()> {
        let scale = 1.0 / (1u64 << (self.bits - 1)) as f64;
        for channel in block {
            let peak = channel.iter().map(|sample| sample.unsigned_abs()).max().unwrap_or(0);
            self.peak = self.peak.max(peak as f64 * scale);
            self.squares += channel.iter().map(|&sample| { let value = sample as f64 * scale; value * value }).sum::<f64>();
        }
        interleave(block, 0..block[0].len(), self.bits.div_ceil(8) as usize, &mut self.bytes, i32::to_le_bytes);
        let Lossless { temporary, encoder, bytes, sizes, .. } = self;
        encoder.add(bytes, &mut |frame| {
            *sizes += frame.len() as u64;
            temporary.file.write_all(&frame).map_err(write_failed)
        })
    }

    fn verify(&mut self, expected: &Expected, decoded: &Decoded) -> R<Vec<Check>> {
        let Lossless { temporary, encoder, sizes, .. } = self;
        encoder.finish(&mut |frame| {
            *sizes += frame.len() as u64;
            temporary.file.write_all(&frame).map_err(write_failed)
        })?;
        temporary.file.rewind().map_err(write_failed)?;
        let head = encoder.head();
        temporary.file.write_all(&head).map_err(write_failed)?;

        let path = &self.temporary.path;
        let unreadable = |e: PErr| {
            PErr::new("verification_failed", "mismatch", format!("the finished file cannot be read: {}", e.message))
        };
        let output = probe::probe(path).map_err(unreadable)?;
        let read = Sound::open(path, 1).map_err(unreadable)?;
        let mut samples = 0;
        let again = read.decode_exact(|block| R::Ok(samples += block[0].len() as u64)).map_err(unreadable)?;
        let mask = |mask: Option<u32>| mask.map_or("usual".to_string(), |mask| format!("0x{mask:X}"));
        let mut checks = expected.stated("flac", &output);
        checks.extend([
            Check::same("frames_decoded", Some(expected.frames), Some(decoded.frames)),
            Check::same("pcm_samples", Some(expected.samples), Some(samples)),
            Check::same("bits_per_sample", Some(self.bits), read.bits),
            Check::same("channel_mask", Some(mask(self.mask)), Some(mask(read.mask))),
            Check::same("output_size", Some(self.sizes), Some(output.format.size)),
            Check::same("data_digest", Some(hexadecimal(&self.encoder.checksum())), again.md5.map(|md5| hexadecimal(&md5))),
        ]);
        checks.extend(source_md5(decoded));
        Ok(checks)
    }
}

/// What is in the place of the output, once it has been checked.
struct Written {
    temporary: Temporary,
    codec: &'static str,
    bits: u32,
    size: u64,
    peak: f64,
    squares: f64,
    checks: Vec<Check>,
}

fn write_flac(path: &str, sound: &Sound, expected: &Expected) -> R<(Written, Decoded)> {
    let mut output = Lossless::create(path, sound)?;
    let decoded = match sound.bits {
        Some(_) => sound.decode_exact(|block| output.write(block))?,
        None => {
            let mut steps = vec![Vec::new(); sound.channels];
            sound.decode(|block| {
                for (steps, samples) in steps.iter_mut().zip(block) {
                    steps.clear();
                    steps.extend(samples.iter().map(|&sample| quantized(sample) as i32));
                }
                output.write(&steps)
            })?
        }
    };
    let checks = output.verify(expected, &decoded)?;
    let Lossless { temporary, bits, sizes: size, peak, squares, .. } = output;
    Ok((Written { temporary, codec: "flac", bits, size, peak, squares, checks }, decoded))
}

fn write_wav(path: &str, sound: &Sound, expected: &Expected) -> R<(Written, Decoded)> {
    let form = Form::of(sound);
    let mut output = Output::create(path, sound.sample_rate, sound.channels, sound.samples, form)?;
    let decoded = match sound.bits {
        Some(_) => sound.decode_exact(|block| output.write_exact(block))?,
        None => sound.decode(|block| output.write(block))?,
    };
    let data = (form.width() * output.channels) as u64 * output.samples;
    output.temporary.file.write_all(wav::padding(data)).map_err(write_failed)?;
    let checks = output.verify(expected, &decoded)?;
    let (codec, size) = (output.codec_name(), output.header + output.sizes(output.samples));
    let Output { temporary, peak, squares, .. } = output;
    Ok((Written { temporary, codec, bits: form.bits[1], size, peak, squares, checks }, decoded))
}

/// What was expected of the output, and what it is.
struct Check {
    name: &'static str,
    expected: String,
    actual: String,
    ok: bool,
}

impl Check {
    fn new(name: &'static str, expected: String, actual: String) -> Check {
        Check { ok: expected == actual, name, expected, actual }
    }

    /// A check for equality. What is not known is equal to nothing.
    fn same<E: ToString, A: ToString>(name: &'static str, expected: Option<E>, actual: Option<A>) -> Check {
        let is_known = expected.is_some() && actual.is_some();
        let text = |value: Option<String>| value.unwrap_or_default();
        let check = Check::new(name, text(expected.map(|e| e.to_string())), text(actual.map(|a| a.to_string())));
        Check { ok: check.ok && is_known, ..check }
    }

    fn fields(&self) -> Fields {
        vec![
            ("name", text(self.name)),
            ("expected", text(&self.expected)),
            ("actual", text(&self.actual)),
            ("ok", plain(self.ok)),
        ]
    }
}

/// The error for the checks that have failed, if there are any.
fn failure(checks: &[Check]) -> R<()> {
    let failed: Vec<&Check> = checks.iter().filter(|check| !check.ok).collect();
    if failed.is_empty() {
        return Ok(());
    }
    let names: Vec<&str> = failed.iter().map(|check| check.name).collect();
    let checks: Vec<String> = failed.iter().map(|check| probe::object(&check.fields())).collect();
    Err(PErr::with_details(
        "verification_failed",
        "mismatch",
        format!("verification failed for checks: {}", names.join(", ")),
        format!("{{\"checks\":[{}]}}", checks.join(",")),
    ))
}

// ===================== The report =====================

struct Report {
    input: Fields,
    output: Fields,
    decode: Fields,
    stream: Fields,
    checks: Vec<Fields>,
}

impl Report {
    fn json(&self) -> String {
        let object = |fields: &Fields| probe::json(fields, "  ");
        let array = |rows: &[Fields]| {
            let rows: Vec<String> = rows.iter().map(|row| format!("    {}", probe::json(row, "    "))).collect();
            format!("[\n{}\n  ]", rows.join(",\n"))
        };
        format!(
            "{{\n  \"input\": {},\n  \"output\": {},\n  \"decode\": {},\n  \"streams\": {},\n  \"verified\": true,\n  \"checks\": {}\n}}\n",
            object(&self.input),
            object(&self.output),
            object(&self.decode),
            array(std::slice::from_ref(&self.stream)),
            array(&self.checks)
        )
    }

    fn xml(&self) -> String {
        let checks: String = self.checks.iter().map(|check| format!("    <check{} />\n", probe::xml(check))).collect();
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<decode verified=\"true\">\n  <input{} />\n  <output{} />\n  \
             <selection{} />\n  <streams>\n    <stream{} />\n  </streams>\n  <checks>\n{checks}  </checks>\n</decode>\n",
            probe::xml(&self.input),
            probe::xml(&self.output),
            probe::xml(&self.decode),
            probe::xml(&self.stream)
        )
    }

    fn csv(&self) -> String {
        let rows = [("input", &self.input), ("output", &self.output), ("decode", &self.decode), ("stream", &self.stream)];
        let rows = rows.into_iter().chain(self.checks.iter().map(|check| ("check", check)));
        rows.map(|(name, fields)| format!("{name}{}\n", probe::csv(fields))).collect::<String>() + "verified,true\n"
    }
}

// ===================== The command =====================

struct Args {
    render: fn(&Report) -> String,
    overwrite: bool,
    track: usize,
    input: String,
    output: String,
}

/// `None` if the arguments are not valid. The last one counts if an option is
/// given more than once.
fn parse_args(args: &[String]) -> Option<Args> {
    let (mut render, mut overwrite, mut track): (fn(&Report) -> String, _, _) = (Report::json, false, 1);
    let (mut input, mut output) = (None, None);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if !arg.starts_with("--") {
            if input.replace(arg.clone()).is_some() {
                return None;
            }
            continue;
        }
        if arg == "--overwrite" {
            overwrite = true;
            continue;
        }
        let (name, value) = match arg.split_once('=') {
            Some(option) => option,
            None => (arg.as_str(), args.next()?.as_str()),
        };
        match (name, value) {
            ("--format", "json") => render = Report::json,
            ("--format", "xml") => render = Report::xml,
            ("--format", "csv") => render = Report::csv,
            ("--track", number) => track = number.parse().ok()?,
            ("--output", path) => output = Some(path.to_string()),
            _ => return None,
        }
    }
    Some(Args { render, overwrite, track, input: input?, output: output? })
}

fn run(args: &Args) -> R<String> {
    differs_from(&args.output, &[&args.input])?;
    if !args.overwrite {
        is_free(&args.output)?;
    }
    let name = args.output.to_lowercase();
    let is_flac = name.ends_with(".flac");
    if !is_flac && !name.ends_with(".wav") {
        let message = "decode writes WAV and FLAC; the output path must end in .wav or .flac";
        return Err(PErr::new("unsupported_format", "unsupported_output", message));
    }

    let input = probe::probe(&args.input)?;
    // From WAV to WAV there is nothing to do, and the error says so.
    let sound = if is_flac { Sound::open_any(&args.input, args.track)? } else { Sound::open(&args.input, args.track)? };
    if is_flac && sound.bits.is_none() && sound.profile == "uncompressed" {
        return Err(unsupported("unsupported_output", "FLAC has no real numbers, and the sound is stored in them; WAV can be written"));
    }
    let stream = input.streams.get(sound.stream_index).cloned().unwrap_or_default();
    let expected = Expected {
        sample_rate: stream.sample_rate,
        channels: stream.channels,
        duration: sound.duration,
        tolerance: sound.tolerance,
        drift: sound.drift,
        frames: sound.needed,
        samples: sound.samples,
    };

    let write = if is_flac { write_flac } else { write_wav };
    let (Written { temporary, codec, bits, size, peak, squares, checks }, decoded) = write(&args.output, &sound, &expected)?;
    failure(&checks)?;
    temporary.put_in_place(&args.output, args.overwrite)?;
    let rms = (squares / (sound.samples * sound.channels as u64).max(1) as f64).sqrt();

    let report = Report {
        input: vec![
            ("path", text(&args.input)),
            ("format_name", text(input.format.format_name)),
            ("duration", input.format.duration.and_then(seconds)),
            ("size", plain(input.format.size)),
            ("streams", plain(input.streams.len())),
            ("unrecognized_bytes", plain(input.format.unrecognized_bytes)),
            ("missing_frames", input.format.missing_frames.and_then(plain)),
            ("left_out", input.format.left_out()),
        ],
        output: vec![("path", text(&args.output)), ("size", plain(size))],
        decode: vec![
            ("audio_tracks", plain(sound.audio_tracks)),
            ("selected_audio_track", plain(sound.track)),
            ("selected_stream_index", plain(sound.stream_index)),
            ("codec_name", text(sound.codec)),
            ("profile", text(sound.profile)),
            ("frames", plain(sound.frames)),
            ("samples_per_channel", plain(sound.samples)),
            ("priming_samples", plain(sound.priming)),
            ("trailing_samples", plain(sound.trailing)),
            ("sample_rate", plain(sound.sample_rate)),
            ("channels", plain(sound.channels)),
            ("peak_abs", seconds(peak)),
            ("rms", seconds(rms)),
            ("start_time", seconds(sound.start_time)),
            ("silence_samples", plain(sound.silence)),
            ("drift", seconds(sound.drift)),
            ("silent_frames", plain(decoded.silent_frames)),
            ("trim_source", text(sound.trim_source)),
            ("dialogue_level", sound.dialogue_level.and_then(plain)),
        ],
        stream: vec![
            ("index", plain(0)),
            ("codec_name", text(codec)),
            ("codec_type", text("audio")),
            ("samples", plain(sound.samples)),
            ("duration", seconds(sound.samples as f64 / sound.sample_rate as f64)),
            ("bits_per_sample", plain(bits)),
        ],
        checks: checks.iter().map(Check::fields).collect(),
    };
    Ok((args.render)(&report))
}

fn main() {
    let component = component::Component {
        name: "decode",
        options: &["--format", "--output", "--overwrite", "--track"],
        arguments: "[--format json|xml|csv] [--overwrite] [--track <n>] <input> --output <path>",
    };
    component::main(component, parse_args, |args| vec![&args.input, &args.output], run)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Seek, SeekFrom};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Two channels of pseudo-random samples, some of them beyond full scale.
    fn block(count: usize) -> Vec<Vec<f32>> {
        let mut seed = 0x2545_f491u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed as f32 / u32::MAX as f32) * 2.4 - 1.2
        };
        (0..2).map(|_| (0..count).map(|_| next()).collect()).collect()
    }

    /// The bytes of a block of two channels in the file.
    fn stored(block: &[Vec<f32>]) -> Vec<u8> {
        let mut bytes = vec![1; 4 * block[0].len()];
        store::<2>(block, &mut bytes);
        bytes
    }

    fn output(channels: usize, samples: u64) -> Output {
        output_of(Form { bits: [16; 2], mask: None }, channels, samples)
    }

    fn output_of(form: Form, channels: usize, samples: u64) -> Output {
        static NUMBER: AtomicUsize = AtomicUsize::new(0);
        let name = format!("omva-decode-{}-{}.wav", std::process::id(), NUMBER.fetch_add(1, Ordering::Relaxed));
        Output::create(std::env::temp_dir().join(name).to_str().unwrap(), 44100, channels, samples, form).unwrap()
    }

    /// The checks that fail in a file of 44.1 kHz with these channels and
    /// samples.
    fn failed(output: &mut Output, samples: u64) -> Vec<&'static str> {
        let expected = Expected {
            sample_rate: Some(44100),
            channels: Some(output.channels as u32),
            duration: samples as f64 / 44100.0,
            tolerance: 1e-6,
            drift: 0.0,
            frames: 5,
            samples,
        };
        output.verify(&expected, &Decoded { frames: 5, ..Decoded::default() }).unwrap().iter().filter(|check| !check.ok).map(|check| check.name).collect()
    }

    #[test]
    fn what_is_written_corresponds_to_the_samples() {
        let mut first = block(5000);
        // The ends of the range, zeros, and values halfway between two integers.
        let edges = [1.0, -1.0, 1.5, -7.0, 0.0, -0.0, 0.5 / 32767.0, -2.5 / 32767.0];
        first[0][..edges.len()].copy_from_slice(&edges);
        let mut stereo = output(2, 5001);
        stereo.write(&first).unwrap();
        stereo.write(&block(1)).unwrap();
        assert_eq!((stereo.mismatched, stereo.samples), (0, 5001));
        assert_eq!(failed(&mut stereo, 5001), [""; 0]);
        assert_eq!(stereo.peak, 7.0);
        let bytes = std::fs::read(&stereo.temporary.path).unwrap();
        let left = |i: usize| i16::from_le_bytes([bytes[44 + 4 * i], bytes[45 + 4 * i]]);
        assert_eq!([0, 1, 2, 3, 4, 5, 6, 7].map(left), [32767, -32767, 32767, -32767, 0, 0, 1, -3]);

        let mut mono = output(1, 3);
        mono.write(&[vec![0.5, -0.5, 0.5]]).unwrap();
        assert_eq!(failed(&mut mono, 3), [""; 0]);
        assert_eq!((mono.peak, mono.squares), (0.5, 0.75));
        assert_eq!(failed(&mut output(2, 0), 0), [""; 0]);
    }

    #[test]
    fn samples_without_loss_come_back_with_all_their_bits() {
        for valid in 4..=32u32 {
            let (least, most) = ((-1i64 << (valid - 1)) as i32, ((1i64 << (valid - 1)) - 1) as i32);
            for channels in [1, 2, 6] {
                let form = Form { bits: [valid.next_multiple_of(8), valid], mask: Some(USUAL[channels - 1]) };
                let block: Vec<Vec<i32>> = (0..channels as i32).map(|c| vec![least, most, 0, -1, c, 1, c % 2 - 1]).collect();
                let mut output = output_of(form, channels, 7);
                output.write_exact(&block).unwrap();
                let data = form.width() as u64 * channels as u64 * 7;
                output.temporary.file.write_all(wav::padding(data)).unwrap();
                assert_eq!(failed(&mut output, 7), [""; 0], "{valid} bits, {channels} channels");
                assert_eq!(output.peak, 1.0);
                // Each bit of a sample counts.
                for (bit, sample) in (0..form.bits[0]).flat_map(|bit| [(bit, -1), (bit, 1)]) {
                    let mut bytes = form.stored(sample)[..form.width()].to_vec();
                    bytes[bit as usize / 8] ^= 1 << (bit % 8);
                    assert_ne!(form.sample(&bytes), Some(sample), "bit {bit} of {valid}");
                }
            }
        }
        // The lowest byte comes first, 8 bits have no sign, and 12 are the upper ones of 16.
        let of = |valid: u32, sample| {
            let form = Form { bits: [valid.next_multiple_of(8), valid], mask: None };
            form.stored(sample)[..form.width()].to_vec()
        };
        assert_eq!([of(8, -128), of(8, 127), of(12, -2), of(24, 0x123456)], [vec![0], vec![255], vec![0xE0, 0xFF], vec![0x56, 0x34, 0x12]]);
    }

    #[test]
    fn samples_that_do_not_correspond_are_counted() {
        let good = block(5000);
        // Write one thing, and compare it with another.
        let mismatched = |written: Vec<u8>, block: &[Vec<f32>]| {
            let mut output = output(2, 5000);
            output.temporary.file.write_all(&written).unwrap();
            output.compare(block).unwrap();
            output.mismatched
        };
        let differ = |a: &[u8], b: &[u8]| a.chunks(2).zip(b.chunks(2)).filter(|(a, b)| a != b).count() as u64;

        let swapped = stored(&[good[1].clone(), good[0].clone()]);
        assert_eq!(mismatched(swapped.clone(), &good), differ(&swapped, &stored(&good)));
        assert!(differ(&swapped, &stored(&good)) > 9000);
        let mut late = stored(&good);
        late.copy_within(..19996, 4);
        assert_eq!(mismatched(late.clone(), &good), differ(&late, &stored(&good)));
        let mut one = stored(&good);
        one[2 * 1234] ^= 1;
        assert_eq!(mismatched(one, &good), 1);
        // 32768 instead of 32767 moves a sample by up to one step. About half
        // of those below full scale end on another integer.
        let louder = good.iter().map(|samples| samples.iter().map(|x| x.clamp(-1.0, 1.0) * (32768.0 / 32767.0)).collect());
        assert!(mismatched(stored(&louder.collect::<Vec<_>>()), &good) > 3500);
        // What is not a finite number corresponds to nothing.
        let mut broken = good.clone();
        (broken[0][100], broken[1][100], broken[1][101]) = (f32::NAN, f32::INFINITY, f32::NEG_INFINITY);
        assert_eq!(mismatched(stored(&broken), &broken), 3);
        // The file ends too early.
        let mut short = output(2, 5000);
        short.temporary.file.write_all(&stored(&good)[..19999]).unwrap();
        assert_eq!(short.compare(&good).unwrap_err().code, "write_failed");
    }

    #[test]
    fn a_file_that_changes_after_the_comparison_fails() {
        let good = block(5000);
        let after = |change: &dyn Fn(&mut File)| {
            let mut output = output(2, 5000);
            output.write(&good).unwrap();
            change(&mut output.temporary.file);
            failed(&mut output, 5000)
        };
        let put = |at: u64, bytes: &[u8]| {
            let bytes = bytes.to_vec();
            move |file: &mut File| {
                file.seek(SeekFrom::Start(at)).unwrap();
                file.write_all(&bytes).unwrap();
            }
        };
        assert_eq!(after(&|_| {}), [""; 0]);
        assert_eq!(after(&put(44 + 9999, &[0x55, 0xAA])), ["data_digest"]);
        // The sample rate, and one more frame than the header states.
        assert_eq!(after(&put(24, &48000u32.to_le_bytes())), ["stream0.sample_rate", "stream0.duration", "format.duration"]);
        assert_eq!(after(&put(44 + 20000, &[0; 4])), ["output_size"]);
        // The channels, with everything that depends on them.
        let mono = put(22, &[1, 0, 0x44, 0xAC, 0, 0, 0x88, 0x58, 1, 0, 2, 0]);
        assert_eq!(after(&mono), ["stream0.channels", "stream0.duration", "format.duration", "pcm_samples"]);

        // A frame is missing at the end, or the file is no WAV file.
        let unreadable = |change: &dyn Fn(&mut File)| {
            let mut output = output(2, 5000);
            output.write(&good).unwrap();
            change(&mut output.temporary.file);
            let expected = Expected { sample_rate: None, channels: None, duration: 0.0, tolerance: 0.0, drift: 0.0, frames: 0, samples: 0 };
            let error = output.verify(&expected, &Decoded::default()).err().unwrap();
            (error.category, error.code)
        };
        let mismatch = ("verification_failed".to_string(), "mismatch".to_string());
        assert_eq!(unreadable(&|file| file.set_len(44 + 19996).unwrap()), mismatch);
        assert_eq!(unreadable(&put(0, b"XXXX")), mismatch);
    }

    #[test]
    fn what_the_input_states_is_checked() {
        let mut output = output(1, 4410);
        output.write(&[vec![0.25; 4410]]).unwrap();
        let expected = Expected {
            sample_rate: None,
            channels: Some(2),
            duration: 0.1003,
            tolerance: 0.0002,
            drift: 0.0003,
            frames: 6,
            samples: 4410,
        };
        let checks = output.verify(&expected, &Decoded { frames: 5, ..Decoded::default() }).unwrap();
        let error = failure(&checks).unwrap_err();
        let names = "stream0.sample_rate, stream0.channels, stream0.duration, format.duration, drift, frames_decoded";
        assert_eq!(error.message, format!("verification failed for checks: {names}"));
        let details = error.details.unwrap();
        assert!(details.starts_with("{\"checks\":[{\"name\":\"stream0.sample_rate\",\"expected\":\"\",\"actual\":\"44100\",\"ok\":false},"));
        assert!(details.contains("{\"name\":\"drift\",\"expected\":\"<= 0.000200\",\"actual\":\"0.000300\",\"ok\":false}"));
    }

    #[test]
    fn arguments_are_read_in_any_order() {
        let read = |args: &str| {
            let args: Vec<String> = args.split(' ').map(str::to_string).collect();
            parse_args(&args).map(|args| (args.input, args.output, args.track, args.overwrite))
        };
        let expected = |track, overwrite| Some(("in.mp4".to_string(), "out.wav".to_string(), track, overwrite));
        assert_eq!(read("in.mp4 --output out.wav"), expected(1, false));
        assert_eq!(read("--track=3 --output=x --overwrite in.mp4 --track 2 --output out.wav --format=xml"), expected(2, true));
        for wrong in ["in.mp4", "--output out.wav", "in.mp4 b --output out.wav", "in.mp4 --output", "in.mp4 --output out.wav --format txt"] {
            assert_eq!(read(wrong), None, "{wrong}");
        }
        for wrong in ["--track x", "--track -1", "--unknown", "--unknown=1", "--overwrite=1"] {
            assert_eq!(read(&format!("in.mp4 --output out.wav {wrong}")), None, "{wrong}");
        }
    }
}
