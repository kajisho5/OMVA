//! decode: writes the sound of an MP4, MOV or MP3 file into a WAV file with
//! 16 bits. Specification: docs/audio-decode-spec.md.

use omva::digest::Digest;
use omva::input::{Input, Source};
use omva::measure::wav::corresponding;
use omva::output::{differs_from, is_free, write_failed, Temporary};
use omva::probe::{self, plain, seconds, text, Fields};
use omva::sound::{quantized, Sound};
use omva::{err_json, wav, PErr, R};
use std::fs::File;
use std::io::{Read, Write};

#[path = "usage.rs"]
mod usage;

/// So many bytes of the finished file are read at once.
const RUN: u64 = 1 << 20;

// ===================== Writing =====================

/// What a WAV file has in front of its samples. A file that is too long for
/// the 32 bits of its sizes is an RF64 file.
fn header(sample_rate: u32, channels: usize, samples: u64) -> Vec<u8> {
    let frame = 2 * channels as u32;
    let length = samples * frame as u64;
    let format = [
        &b"fmt \x10\0\0\0\x01\0"[..],
        &(channels as u16).to_le_bytes(),
        &sample_rate.to_le_bytes(),
        &(sample_rate * frame).to_le_bytes(),
        &(frame as u16).to_le_bytes(),
        &16u16.to_le_bytes(),
        b"data",
    ];
    let format = format.concat();
    if 36 + length < u32::MAX as u64 {
        let sizes = [36 + length, length].map(|size| (size as u32).to_le_bytes());
        [&b"RIFF"[..], &sizes[0], b"WAVE", &format, &sizes[1]].concat()
    } else {
        let sizes = [72 + length, length, samples].map(u64::to_le_bytes).concat();
        [&b"RF64\xFF\xFF\xFF\xFFWAVEds64\x1C\0\0\0"[..], &sizes, &[0; 4], &format, &[0xFF; 4]].concat()
    }
}

/// The samples of a block as they lie in the file.
fn stored(block: &[Vec<f32>]) -> Vec<u8> {
    let frame = 2 * block.len();
    let mut bytes = vec![0; frame * block[0].len()];
    for (channel, samples) in block.iter().enumerate() {
        for (bytes, sample) in bytes.chunks_exact_mut(frame).zip(samples) {
            bytes[2 * channel..][..2].copy_from_slice(&quantized(*sample).to_le_bytes());
        }
    }
    bytes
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
    channels: usize,
    samples: u64,
    mismatched: u64,
    /// Of the bytes that have been compared.
    digest: Digest,
    peak: f64,
    /// The sum of the squares in each channel.
    squares: Vec<f64>,
}

impl Output {
    fn create(path: &str, sample_rate: u32, channels: usize, samples: u64) -> R<Output> {
        let mut temporary = Temporary::create(path)?;
        let mut header = header(sample_rate, channels, samples);
        temporary.file.write_all(&header).map_err(write_failed)?;
        let mut reader = File::open(&temporary.path).map_err(write_failed)?;
        reader.read_exact(&mut header).map_err(write_failed)?;
        Ok(Output {
            temporary,
            reader,
            header: header.len() as u64,
            channels,
            samples: 0,
            mismatched: 0,
            digest: Digest::new(),
            peak: 0.0,
            squares: vec![0.0; channels],
        })
    }

    fn write(&mut self, block: &[Vec<f32>]) -> R<()> {
        self.temporary.file.write_all(&stored(block)).map_err(write_failed)?;
        for (samples, squares) in block.iter().zip(&mut self.squares) {
            for sample in samples.iter().map(|&sample| sample as f64) {
                self.peak = self.peak.max(sample.abs());
                *squares += sample * sample;
            }
        }
        self.compare(block)
    }

    /// Read a block back, and compare it with the samples it was written from.
    fn compare(&mut self, block: &[Vec<f32>]) -> R<()> {
        let count = self.channels * block[0].len();
        let mut bytes = vec![0; 2 * count];
        self.reader.read_exact(&mut bytes).map_err(write_failed)?;
        let value = |frame: usize, channel: usize| match block[channel][frame] {
            sample if sample.is_finite() => sample.clamp(-1.0, 1.0) as f64 * 32767.0,
            _ => f64::NAN,
        };
        self.mismatched += count as u64 - corresponding(&bytes, 2, self.channels, value);
        self.digest.update(&bytes);
        self.samples += block[0].len() as u64;
        Ok(())
    }

    fn rms(&self) -> f64 {
        let count = self.samples * self.channels as u64;
        (self.squares.iter().sum::<f64>() / count.max(1) as f64).sqrt()
    }

    /// Open the finished file anew and check it. `frames` have been decoded.
    fn verify(&mut self, expected: &Expected, frames: u64) -> R<Vec<Check>> {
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

        let stream = output.streams.first().cloned().unwrap_or_default();
        let size = self.header + 2 * self.channels as u64 * expected.samples;
        let compared = std::mem::replace(&mut self.digest, Digest::new()).finish();
        let Expected { duration, tolerance, drift, .. } = *expected;
        let mut checks = vec![
            Check::same("stream_count", Some(1), Some(output.streams.len())),
            Check::same("stream0.codec_type", Some("audio"), Some(stream.codec_type)),
            Check::same("stream0.codec_name", Some("pcm_s16le"), Some(&stream.codec_name)),
            Check::same("stream0.sample_rate", expected.sample_rate, stream.sample_rate),
            Check::same("stream0.channels", expected.channels, stream.channels),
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
        checks.extend([
            Check::same("frames_decoded", Some(expected.frames), Some(frames)),
            Check::same("pcm_samples", Some(expected.samples), read.samples()),
            Check::same("output_size", Some(size), Some(file.length())),
            Check::same("mismatched_samples", Some(0), Some(self.mismatched)),
            Check::same("data_digest", Some(compared), Some(digest.finish())),
        ]);
        Ok(checks)
    }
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
    if !args.output.to_lowercase().ends_with(".wav") {
        let message = "decode writes WAV; the output path must end in .wav";
        return Err(PErr::new("unsupported_format", "unsupported_output", message));
    }

    let input = probe::probe(&args.input)?;
    let sound = Sound::open(&args.input, args.track)?;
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

    let mut output = Output::create(&args.output, sound.sample_rate, sound.channels, sound.samples)?;
    let decoded = sound.decode(|block| output.write(block))?;
    let checks = output.verify(&expected, decoded.frames)?;
    failure(&checks)?;
    let size = output.header + 2 * output.channels as u64 * output.samples;
    let (peak, rms) = (output.peak, output.rms());
    output.temporary.put_in_place(&args.output, args.overwrite)?;

    let report = Report {
        input: vec![
            ("path", text(&args.input)),
            ("format_name", text(input.format.format_name)),
            ("duration", input.format.duration.and_then(seconds)),
            ("size", plain(input.format.size)),
            ("streams", plain(input.streams.len())),
            ("unrecognized_bytes", plain(input.format.unrecognized_bytes)),
            ("missing_frames", input.format.missing_frames.and_then(plain)),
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
        ],
        stream: vec![
            ("index", plain(0)),
            ("codec_name", text("pcm_s16le")),
            ("codec_type", text("audio")),
            ("samples", plain(sound.samples)),
            ("duration", seconds(sound.samples as f64 / sound.sample_rate as f64)),
        ],
        checks: checks.iter().map(Check::fields).collect(),
    };
    Ok((args.render)(&report))
}

fn main() {
    let code = real_main();
    let _ = std::io::stdout().flush();
    std::process::exit(code);
}

fn real_main() -> i32 {
    let mut usage = usage::Usage::start("decode", &["--format", "--output", "--overwrite", "--track"]);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(args) = parse_args(&args) else {
        eprintln!("Usage: decode [--format json|xml|csv] [--overwrite] [--track <n>] <input> --output <path>");
        usage.set_end("usage", None);
        return 2;
    };
    usage.set_files(&[&args.input, &args.output]);
    match run(&args) {
        Ok(report) => {
            print!("{report}");
            0
        }
        Err(e) => {
            eprintln!("{}", err_json(&e));
            usage.set_end(&e.category, Some(&e.code));
            1
        }
    }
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

    fn output(channels: usize, samples: u64) -> Output {
        static NUMBER: AtomicUsize = AtomicUsize::new(0);
        let name = format!("omva-decode-{}-{}.wav", std::process::id(), NUMBER.fetch_add(1, Ordering::Relaxed));
        Output::create(std::env::temp_dir().join(name).to_str().unwrap(), 44100, channels, samples).unwrap()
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
        output.verify(&expected, 5).unwrap().iter().filter(|check| !check.ok).map(|check| check.name).collect()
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
        assert_eq!((mono.peak, mono.rms()), (0.5, 0.5));
        assert_eq!(failed(&mut output(2, 0), 0), [""; 0]);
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
            let error = output.verify(&expected, 0).err().unwrap();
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
        let checks = output.verify(&expected, 5).unwrap();
        let error = failure(&checks).unwrap_err();
        let names = "stream0.sample_rate, stream0.channels, stream0.duration, format.duration, drift, frames_decoded";
        assert_eq!(error.message, format!("verification failed for checks: {names}"));
        let details = error.details.unwrap();
        assert!(details.starts_with("{\"checks\":[{\"name\":\"stream0.sample_rate\",\"expected\":\"\",\"actual\":\"44100\",\"ok\":false},"));
        assert!(details.contains("{\"name\":\"drift\",\"expected\":\"<= 0.000200\",\"actual\":\"0.000300\",\"ok\":false}"));
    }

    /// A file of `length` bytes that begins with `start`.
    struct Sparse {
        start: Vec<u8>,
        length: u64,
    }

    impl Source for Sparse {
        fn length(&self) -> u64 {
            self.length
        }

        fn read_at(&self, at: u64, into: &mut [u8]) -> R<()> {
            into.fill(0);
            let at = (at as usize).min(self.start.len());
            into.iter_mut().zip(&self.start[at..]).for_each(|(into, byte)| *into = *byte);
            Ok(())
        }
    }

    #[test]
    fn a_long_file_has_a_header_with_sizes_of_64_bits() {
        let read = |channels: usize, samples: u64| {
            let start = header(48000, channels, samples);
            let length = start.len() as u64 + samples * 2 * channels as u64;
            let read = wav::read(&Sparse { start: start.clone(), length }).unwrap();
            assert_eq!((read.samples(), read.rest, read.data.end), (Some(samples), 0, length));
            assert_eq!((read.codec().as_str(), read.channels as usize, read.sample_rate), ("pcm_s16le", channels, 48000));
            assert_eq!((read.byte_rate, read.block_align), (96000 * channels as u32, 2 * channels as u16));
            (start[..4].to_vec(), start.len())
        };
        // Ten hours, and the longest file that a short header can state.
        assert_eq!(read(2, 48000 * 36000), (b"RF64".to_vec(), 80));
        for (channels, most) in [(1, 2147483629), (2, 1073741814)] {
            assert_eq!(read(channels, most), (b"RIFF".to_vec(), 44));
            assert_eq!(read(channels, most + 1), (b"RF64".to_vec(), 80));
        }
        // The size of the file without its first 8 bytes.
        let long = header(48000, 2, 1 << 40);
        assert_eq!(long[20..28], (72 + (4u64 << 40)).to_le_bytes());
        assert_eq!(long[36..44], (1u64 << 40).to_le_bytes());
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
