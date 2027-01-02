//! Runs convert on small files that are built box by box, and reads its outputs
//! back. No other program is needed.

use omva::aac::encode::{Encoder, Request, Settings, PRIMING};
use omva::math::{from_decibels, log10, turn};
use omva::measure::loudness::Meter;
use omva::movie::Movie;
use omva::sound::Sound;
use omva::subtitles::{read_sample, BOLD, ITALIC};
use std::process::{Command, Output};

// Not every test program needs all of it.
#[allow(dead_code)]
#[path = "../src/test_files.rs"]
mod test_files;
use test_files::*;

#[path = "convert/drawn.rs"]
mod drawn;
#[path = "convert/codecs.rs"]
mod codecs;
#[path = "convert/pictures.rs"]
mod pictures;

const RATE: u32 = 48000;

fn run(arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_convert")).args(arguments).env_remove("OMVA_USAGE_LOG").output().unwrap()
}

/// Run a request that has to succeed. Returns the report without spaces behind
/// colons, and the output.
fn succeed(input: &TestFile, arguments: &[&str]) -> (String, TestFile) {
    let output = TestFile::new(&[]);
    let result = run(&[&[input.path()], arguments, &["--overwrite", "--output", output.path()]].concat());
    assert!(result.status.success(), "{arguments:?}: {}", String::from_utf8_lossy(&result.stderr));
    let report = String::from_utf8(result.stdout).unwrap().replace(": ", ":");
    assert!(report.contains("\"verified\":true"), "{report}");
    (report, output)
}

/// Run a request that has to fail with this code and a message that contains
/// `about`. The file in its way stays as it is, and nothing is left behind.
/// Returns the error.
fn fail(input: &TestFile, arguments: &[&str], code: &str, about: &str) -> String {
    let output = TestFile::new(b"mine");
    let result = run(&[&[input.path()], arguments, &["--overwrite", "--output", output.path()]].concat());
    let error = String::from_utf8(result.stderr).unwrap();
    assert_eq!((result.status.code(), output.read()), (Some(1), b"mine".to_vec()), "{error}");
    assert!(result.stdout.is_empty());
    assert!(error.contains(&format!("\"code\":\"{code}\"")) && error.contains(about), "{arguments:?}: {error}");
    let (folder, name) = output.path().rsplit_once(['/', '\\']).unwrap();
    let is_rest = |file: &str| file.starts_with(name) && file != name;
    let files = std::fs::read_dir(folder).unwrap().map(|file| file.unwrap().file_name().to_string_lossy().into_owned());
    assert_eq!(files.filter(|file| is_rest(file)).collect::<Vec<_>>(), Vec::<String>::new());
    error
}

/// A tone in both channels. `level` tells its peak in decibels at a sample.
fn tone(count: usize, level: impl Fn(usize) -> f64) -> Vec<Vec<f32>> {
    let value = |frequency: f64, i: usize| (from_decibels(level(i)) * turn(i as f64 * frequency / RATE as f64).0) as f32;
    [440.0, 997.0].map(|frequency| (0..count).map(|i| value(frequency, i)).collect()).to_vec()
}

/// A track with this sound as AAC, which begins `start` samples behind the
/// start of the movie.
fn aac_track(samples: &[Vec<f32>], start: u32) -> TestTrack {
    let settings = Settings::new(Request { sample_rate: RATE, channels: samples.len(), bit_rate: 192_000 }).unwrap();
    let mut encoder = Encoder::new(&settings);
    let borrowed: Vec<&[f32]> = samples.iter().map(Vec::as_slice).collect();
    let mut frames = encoder.push(&borrowed).unwrap();
    frames.extend(encoder.finish().unwrap());
    let units: Vec<Vec<u8>> = frames.into_iter().map(|frame| frame.data).collect();
    let length = samples[0].len() as u32;
    let states = |unit: &Vec<u8>| Stated { size: unit.len() as u32, duration: 1024, shift: 0, sync: true };
    let edits = [(start, -1, NORMAL), (length, PRIMING as i32, NORMAL)];
    TestTrack {
        entries: vec![aac(settings.config()[..2].try_into().unwrap(), 192_000)],
        samples: units.iter().map(states).collect(),
        edits: edits[(start == 0) as usize..].to_vec(),
        units,
        ..sound(0)
    }
}

/// The sound of a track as the movie plays it, and its integrated loudness.
fn played(file: &TestFile, track: usize) -> (Sound, Vec<Vec<f32>>, Option<f64>) {
    let sound = Sound::open(file.path(), track).unwrap();
    let mut all = vec![Vec::new(); sound.channels];
    sound
        .decode(|samples| {
            all.iter_mut().zip(samples).for_each(|(all, samples)| all.extend(samples));
            Ok(())
        })
        .unwrap();
    let mut meter = Meter::new(sound.channels, sound.sample_rate, 24);
    let interleaved = |i: usize| all.iter().map(move |samples| (samples[i] as f64 * 8388608.0).round() as i32);
    meter.push(&(0..all[0].len()).flat_map(interleaved).collect::<Vec<_>>());
    let loudness = meter.finish().integrated_lufs;
    (sound, all, loudness)
}

/// The bytes of the samples of a track.
fn samples(movie: &Movie, track: usize) -> Vec<Vec<u8>> {
    let read = |sample: omva::movie::Sample| {
        let mut bytes = vec![0; sample.size as usize];
        movie.read(sample.offset, &mut bytes).unwrap();
        bytes
    };
    movie.tracks[track].samples.iter().map(read).collect()
}

/// What a subtitle track shows: from and to in thousandths of a second, and the
/// text.
fn lines(movie: &Movie, track: usize) -> Vec<(i128, i128, String)> {
    let bytes = samples(movie, track);
    let clock = movie.clock;
    let line = movie.timeline(track, clock);
    let read = |shown: omva::movie::Shown| {
        let text = read_sample(&bytes[shown.sample]).unwrap().text;
        (clock.units(shown.start, 1000), clock.units(shown.end, 1000), text)
    };
    line.shown().map(read).filter(|line| !line.2.is_empty()).collect()
}

fn text_file(text: &str) -> TestFile {
    TestFile::new(text.as_bytes())
}

const TWO_LINES: &str = "1\n00:00:00,100 --> 00:00:00,400\n<b>bold</b> one\n\n2\n00:00:00,500 --> 00:00:09,000\n字幕\n";

/// The type of the box at `path` in `moov`, which can be a track `number` too.
fn has(file: &TestFile, typ: &[u8]) -> bool {
    file.read().windows(typ.len()).any(|bytes| bytes == typ)
}

#[test]
fn the_volume_changes_and_everything_else_stays() {
    // The sound begins 0.1 s late, and is no whole number of frames long.
    for (length, start) in [(48_000, 4800), (40_001, 0), (30_000, 1)] {
        let source = tone(length, |i| if i < 20_000 { -30.0 } else { -36.0 });
        let input = TestFile::new(&progressive(&[video(24), aac_track(&source, start)]));
        let before = played(&input, 1);
        for (arguments, expected) in [(["--loudness", "-20"], -20.0), (["--gain", "-7.5"], before.2.unwrap() - 7.5)] {
            let (report, output) = succeed(&input, &arguments);
            let after = played(&output, 1);
            assert!((after.2.unwrap() - expected).abs() < 0.1, "{:?} instead of {expected}", after.2);
            assert_eq!((after.0.samples, after.0.start_time), (before.0.samples, before.0.start_time));
            assert_eq!(after.0.samples, length as u64);
            // It is the same sound, neither shifted nor with its channels
            // swapped: what differs is far below it.
            let gain = from_decibels(expected - before.2.unwrap());
            for (old, new) in before.1.iter().zip(&after.1) {
                let energy = |values: &mut dyn Iterator<Item = f64>| values.map(|x| x * x).sum::<f64>();
                let difference = energy(&mut old.iter().zip(new).map(|(&old, &new)| old as f64 * gain - new as f64));
                let sound = energy(&mut new.iter().map(|&x| x as f64));
                assert!(difference < sound / 1000.0, "{difference} of {sound}");
            }
            assert!(report.contains("\"action\":\"copied\"") && report.contains("\"action\":\"encoded\""), "{report}");
            let [old, new] = [&input, &output].map(|file| Movie::open(file.path()).unwrap());
            assert_eq!(samples(&old, 0), samples(&new, 0));
            assert_eq!(new.tracks.len(), 2);
            // The media ends with the sound, not with the last frame.
            assert_eq!(new.tracks[1].samples.length(), (PRIMING + length) as i64);
            // One frame is needed in front of each.
            assert!(has(&output, b"roll\0\0\0\x02\0\0\0\x01\xFF\xFF"));
        }
    }
}

/// The unit of time in a file need not be that of the samples.
#[test]
fn the_old_track_can_have_another_timescale() {
    let mut track = aac_track(&tone(48_000, |_| -30.0), 0);
    track.timescale = 90_000;
    track.samples.iter_mut().for_each(|sample| sample.duration = 1920);
    track.edits = vec![(48_000, 1920, NORMAL)];
    let input = TestFile::new(&progressive(&[video(24), track]));
    let (_, output) = succeed(&input, &["--gain", "6"]);
    let (before, after) = (played(&input, 1), played(&output, 1));
    assert_eq!((before.0.samples, after.0.samples, after.0.start_time), (48_000, 48_000, 0.0));
    assert!((after.2.unwrap() - before.2.unwrap() - 6.0).abs() < 0.1);
}

/// Once more with the same request changes nothing.
#[test]
fn a_request_that_is_fulfilled_copies_the_sound() {
    let input = TestFile::new(&progressive(&[video(24), aac_track(&tone(48_000, |_| -30.0), 0)]));
    let (_, once) = succeed(&input, &["--loudness", "-20", "--true-peak", "-1"]);
    let (report, twice) = succeed(&once, &["--loudness", "-20", "--true-peak", "-1"]);
    assert!(report.contains("\"action\":\"copied\", \"reason\":\"the sound is as requested already"), "{report}");
    assert!(!report.contains("\"action\":\"encoded\"") && report.contains("\"gain_db\":0.00"), "{report}");
    let [old, new] = [&once, &twice].map(|file| Movie::open(file.path()).unwrap());
    assert_eq!(samples(&old, 1), samples(&new, 1));
    for change in [["--gain", "0.1"], ["--gain", "-0.1"]] {
        assert!(!succeed(&once, &change).0.contains("\"encoded\""));
    }
    // Someone who states a rate wants that rate.
    let (report, _) = succeed(&once, &["--gain", "0", "--sound-bit-rate", "128000"]);
    assert!(report.contains("\"encoded\"") && report.contains("\"bit_rate\":128000"), "{report}");
    let average = report.split("\"average_bit_rate\":").nth(1).unwrap().split([',', ' ']).next().unwrap().parse::<f64>().unwrap();
    assert!((100_000.0..=140_000.0).contains(&average), "{average}");
}

/// The gate of the measurement lies at a fixed level. With a gain, more of the
/// sound can come above it, and count.
#[test]
fn a_target_is_reached_although_the_gate_stays() {
    let level = |i: usize| match i * 6 / 144_000 {
        0 | 1 => -40.0,
        2 => -54.0,
        _ => -74.0,
    };
    let input = TestFile::new(&progressive(&[aac_track(&tone(144_000, level), 0)]));
    let before = played(&input, 1).2.unwrap();
    let (report, output) = succeed(&input, &["--loudness", "-20"]);
    let after = played(&output, 1).2.unwrap();
    assert!((after + 20.0).abs() < 0.1, "{after}");
    let gain = report.split("\"gain_db\":").nth(1).unwrap().split(',').next().unwrap().parse::<f64>().unwrap();
    assert!((gain - (-20.0 - before)).abs() > 0.2, "the test needs another sound: {gain} dB from {before}");
}

/// With few bits, an encoder adds audible noise, which makes the sound louder.
#[test]
fn a_target_is_reached_although_encoding_adds_noise() {
    let mut random = Random(3);
    let mut low = 0.0;
    let mut hiss = || {
        low = 0.9 * low + 0.1 * random.value();
        (0.3 * low + 0.02 * random.value()) as f32
    };
    let source = [(); 2].map(|_| (0..96_000).map(|_| hiss()).collect()).to_vec();
    let input = TestFile::new(&progressive(&[aac_track(&source, 0)]));
    let before = played(&input, 1).2.unwrap();
    let mut furthest = 0.0f64;
    for (volume, value, expected) in [("--loudness", "-30", -30.0), ("--gain", "-3", before - 3.0)] {
        let (report, output) = succeed(&input, &[volume, value, "--sound-bit-rate", "48000"]);
        let after = played(&output, 1).2.unwrap();
        assert!((after - expected).abs() < 0.1, "{after} instead of {expected}");
        let gain = report.split("\"gain_db\":").nth(1).unwrap().split(',').next().unwrap().parse::<f64>().unwrap();
        furthest = furthest.max((gain - (expected - before)).abs());
    }
    assert!(furthest > 0.1, "the test needs another sound: {furthest}");
    // White noise becomes louder and quieter by leaps when the gain changes.
    let hiss = [(); 2].map(|_| (0..48_000).map(|_| 0.2 * random.value() as f32).collect()).to_vec();
    let input = TestFile::new(&progressive(&[aac_track(&hiss, 0)]));
    for i in 0..4 {
        let target = format!("{}", -24.0 - 0.37 * i as f64);
        succeed(&input, &["--loudness", &target, "--sound-bit-rate", "128000"]);
    }
    // One of these leaps is where the target lies.
    fail(&input, &["--loudness", "-26.59", "--sound-bit-rate", "128000"], "target_unreachable", "a higher bit rate");
}

#[test]
fn peaks_limit_the_volume() {
    // Without a sudden start or end, which would overshoot. The first encoding
    // has raised the peak by some tenths of a decibel.
    let level = |i: usize| -10.0 - 4000usize.saturating_sub(i.min(48_000 - i)) as f64 / 50.0;
    let input = TestFile::new(&progressive(&[aac_track(&tone(48_000, level), 0)]));
    let (report, _) = succeed(&input, &["--gain", "9"]);
    assert!(report.contains("\"sound.integrated_loudness\"") && !report.contains("\"name\":\"sound.true_peak\""), "{report}");
    fail(&input, &["--gain", "10.5"], "target_unreachable", "greatest possible gain is 9.");
    fail(&input, &["--loudness", "0"], "target_unreachable", "sample peak");
    fail(&input, &["--gain", "8", "--true-peak", "-3"], "target_unreachable", "true peak from -9.");
    // Nor may it stay as it is if it is too loud already.
    fail(&input, &["--gain", "0", "--true-peak", "-11"], "target_unreachable", "greatest possible gain is -1.");
    let (report, output) = succeed(&input, &["--gain", "-3", "--true-peak", "-11"]);
    assert!(report.contains("\"name\":\"sound.true_peak\", \"expected\":\"at most -11.00\""), "{report}");
    assert!(played(&output, 1).1.iter().flatten().all(|sample| sample.abs() < 0.3));

    // At this rate the encoder leaves out so much of the hiss that it has to be
    // louder, for which its peaks leave no room.
    let mut random = Random(5);
    let hiss = [(); 2].map(|_| (0..48_000).map(|_| 0.5 * random.value() as f32).collect()).to_vec();
    let input = TestFile::new(&progressive(&[aac_track(&hiss, 0)]));
    let peak = played(&input, 1).1.iter().flatten().fold(0.0f32, |peak, sample| peak.max(sample.abs())) as f64;
    let gain = format!("{:.2}", -20.0 * log10(peak) - 0.01);
    fail(&input, &["--gain", &gain, "--sound-bit-rate", "32000"], "target_unreachable", "greatest possible");

    // What is beyond full scale already can become quieter, but not louder.
    let input = TestFile::new(&progressive(&[aac_track(&tone(48_000, |_| 3.0), 0)]));
    succeed(&input, &["--gain", "-1"]);
    fail(&input, &["--gain", "0.5"], "target_unreachable", "greatest possible gain is 0.00 dB");
}

/// The value of a number in the report.
fn number(report: &str, name: &str) -> Option<f64> {
    let (_, behind) = report.split_once(&format!("\"{name}\":")).unwrap();
    behind.split([',', ' ', '}']).next().unwrap().parse().ok()
}

#[test]
fn a_limiter_lowers_only_the_peaks() {
    // Every half second 10 ms are 14 dB louder.
    let is_loud = |i: usize| i % 24_000 / 480 == 20;
    let sound = tone(144_000, |i| if is_loud(i) { -6.0 } else { -20.0 });
    let input = TestFile::new(&progressive(&[aac_track(&sound, 0)]));
    let request = ["--loudness", "-10", "--true-peak", "-1"];
    fail(&input, &request, "target_unreachable", "--true-peak and --limiter together lower only the peaks");
    let limited = |most| [&request[..], &["--limiter", most]].concat();
    // The error states what is possible, except that encoding raises the peaks.
    let error = fail(&input, &limited("4"), "target_unreachable", "more than the 4.00 dB that --limiter allows; a gain of about ");
    let (_, possible) = error.split_once("a gain of about ").unwrap();
    let words: Vec<&str> = possible.split(' ').collect();
    assert_eq!((words[1], words[5]), ("dB", "gives"), "{error}");
    let (report, _) = succeed(&input, &["--gain", words[0], "--true-peak", "-1", "--limiter", "4.5"]);
    let difference = number(&report, "output_lufs").unwrap() - words[6].parse::<f64>().unwrap();
    // The ceiling is a little lower in the end.
    assert!(difference.abs() < 0.2 && number(&report, "limiter_db").unwrap() > 3.99, "{error}: {report}");

    let (report, output) = succeed(&input, &limited("9"));
    let value = |name| number(&report, name).unwrap_or_else(|| panic!("no {name}: {report}"));
    let (gain, reduction) = (value("gain_db"), value("limiter_db"));
    assert!((value("output_lufs") + 10.0).abs() <= 0.1 && value("output_true_peak_dbtp") <= -1.0, "{report}");
    let needed = value("input_true_peak_dbtp") + gain + 1.0;
    // It starts to limit a little lower if encoding raises the peaks.
    assert!((needed - 0.01..needed + 1.0).contains(&reduction) && reduction <= 9.0, "{needed}: {report}");
    // 10 ms of peaks and 3 ms on each side, six times.
    assert!((0.06..0.1).contains(&value("limited_seconds")), "{report}");
    assert!(report.contains(&format!("\"name\":\"sound.limiter\", \"expected\":\"at most 9.00\", \"actual\":\"{reduction:.2}\"")), "{report}");

    // Between the peaks the sound only gets the gain, and the peaks lose no more
    // than that.
    let (before, after) = (played(&input, 1).1, played(&output, 1).1);
    let energy = |sound: &[Vec<f32>], range: std::ops::Range<usize>| sound[0][range].iter().map(|&x| x as f64 * x as f64).sum::<f64>();
    for start in (0..144_000).step_by(24_000) {
        let change = |range: std::ops::Range<usize>| 10.0 * log10(energy(&after, range.clone()) / energy(&before, range));
        let quiet = change(start + 12_000..start + 22_000);
        assert!((quiet - gain).abs() < 0.1, "{quiet} instead of {gain}");
        let loud = change(start + 9_700..start + 9_980);
        assert!((gain - reduction - 0.2..gain - 1.0).contains(&loud), "{loud} with {gain} and {reduction}");
    }

    // A sound that has the loudness already keeps it if its peaks are too high.
    let target = value("input_lufs").to_string();
    let (report, _) = succeed(&input, &["--loudness", &target, "--true-peak", "-9", "--limiter", "9"]);
    let difference = number(&report, "output_lufs").unwrap() - value("input_lufs");
    assert!(difference.abs() <= 0.1 && number(&report, "gain_db").unwrap() > 0.1, "{report}");

    // The gain is the one that was requested if there is no target.
    let (report, _) = succeed(&input, &["--gain", "9", "--true-peak", "-1", "--limiter", "6"]);
    assert_eq!(number(&report, "gain_db"), Some(9.0), "{report}");
    // Nothing is limited without need.
    let (_, plain) = succeed(&input, &["--gain", "3", "--true-peak", "-1"]);
    let (report, unlimited) = succeed(&input, &["--gain", "3", "--true-peak", "-1", "--limiter", "6"]);
    assert_eq!((number(&report, "limiter_db"), number(&report, "limited_seconds")), (None, None), "{report}");
    assert!(plain.read() == unlimited.read());
}

/// Encoding raises the peaks of a limited sound, the more the fewer bits there are.
/// Then the next attempt has to begin lower.
#[test]
fn a_limited_sound_keeps_its_limit_although_it_is_encoded() {
    let mut random = Random(5);
    // A dull noise that is much louder ten times a second.
    let mut noise = |loud: f32| {
        let mut last = 0.0;
        let next = |i: usize| {
            last += 0.2 * (random.value() as f32 - last);
            last * if i % 4800 < 600 { loud } else { 0.1 }
        };
        (0..60_000).map(next).collect::<Vec<f32>>()
    };
    let input = TestFile::new(&progressive(&[aac_track(&[noise(0.8), noise(0.6)], 0)]));
    for request in [["--loudness", "-10"], ["--gain", "12"]] {
        let more = ["--true-peak", "-2", "--limiter", "20", "--sound-bit-rate", "48000"];
        let (report, _) = succeed(&input, &[&request[..], &more].concat());
        assert!(number(&report, "output_true_peak_dbtp").unwrap() <= -2.0, "{report}");
        match request[0] {
            "--loudness" => assert!((number(&report, "output_lufs").unwrap() + 10.0).abs() <= 0.1, "{report}"),
            _ => assert!(number(&report, "gain_db").unwrap() >= 12.0, "{report}"),
        }
        // More than what is needed in front of the encoder, and the room there.
        let needed = number(&report, "input_true_peak_dbtp").unwrap() + number(&report, "gain_db").unwrap() + 2.0;
        assert!(number(&report, "limiter_db").unwrap() > needed + 0.35, "{needed}: {report}");
    }
}

#[test]
fn a_faint_or_silent_sound_gets_its_gain() {
    let faint = TestFile::new(&progressive(&[aac_track(&tone(48_000, |_| -75.0), 0)]));
    fail(&faint, &["--loudness", "-23"], "target_unreachable", "has none");
    let (_, output) = succeed(&faint, &["--gain", "50"]);
    assert!((played(&output, 1).2.unwrap() + 25.0).abs() < 2.0);
    let (report, _) = succeed(&output, &["--gain", "-60"]);
    assert!(report.contains("\"output_lufs\":null"), "{report}");
    let silent = TestFile::new(&progressive(&[aac_track(&vec![vec![0.0; 20_000]; 2], 0)]));
    let (report, output) = succeed(&silent, &["--gain", "20"]);
    assert!(report.contains("\"input_lufs\":null") && played(&output, 1).1.iter().flatten().all(|&sample| sample == 0.0));
}

/// Two tracks with sound: only one of them changes. What states something about
/// its old sound goes.
#[test]
fn one_of_several_tracks_is_changed() {
    let first = aac_track(&tone(30_000, |_| -30.0), 0);
    let second = aac_track(&tone(48_000, |_| -34.0), 480);
    let mut file = progressive(&[video(24), first, second]);
    let items = [smpb(1024, 0, 30_000), item("iTunNORM", "x"), item("replaygain_track_gain", "x"), item("mood", "calm")];
    // The same name, but not one of iTunes.
    let mut other = item("replaygain_other", "x");
    let at = inside(&other, b"mean") + 4;
    other[at..at + 3].copy_from_slice(b"org");
    let items = [&items[..], &[other]].concat();
    insert(&mut file, &[b"moov"], &metadata(&items));
    // The only `ludt` lies in the last track.
    let tail = inside(&file, b"moov");
    let trak = tail + file[tail..].windows(4).rposition(|typ| typ == b"trak").unwrap() - 4;
    let more = boxed(b"udta", &[boxed(b"ludt", &[7; 20]), boxed(b"name", b"voice")].concat());
    let size = u32::from_be_bytes(file[trak..trak + 4].try_into().unwrap());
    let moov = u32::from_be_bytes(file[tail - 8..tail - 4].try_into().unwrap());
    file.splice(trak + size as usize..trak + size as usize, more.iter().copied());
    put(&mut file, trak, size + more.len() as u32);
    put(&mut file, tail - 8, moov + more.len() as u32);
    let input = TestFile::new(&file);

    let (report, output) = succeed(&input, &["--track", "2", "--gain", "6"]);
    let left_out = [
        "moov/trak[2]/udta/ludt",
        "moov/udta/meta/ilst/----(iTunSMPB)",
        "moov/udta/meta/ilst/----(iTunNORM)",
        "moov/udta/meta/ilst/----(replaygain_track_gain)",
    ];
    for path in left_out {
        assert!(report.contains(path), "{path}: {report}");
    }
    let names = ["mood", "voice", "replaygain_other", "iTunNORM", "ludt"].map(|name| has(&output, name.as_bytes()));
    assert_eq!(names, [true, true, true, false, false]);
    let [old, new] = [&input, &output].map(|file| Movie::open(file.path()).unwrap());
    assert_eq!((samples(&old, 0), samples(&old, 1)), (samples(&new, 0), samples(&new, 1)));
    let (before, after) = (played(&input, 2), played(&output, 2));
    assert!((after.2.unwrap() - before.2.unwrap() - 6.0).abs() < 0.1);
    assert_eq!((before.0.start_time, before.0.samples), (after.0.start_time, after.0.samples));
    // The first track is not the changed one.
    assert_eq!(played(&input, 1).1, played(&output, 1).1);
    fail(&input, &["--track", "3", "--gain", "6"], "track_out_of_range", "");
}

#[test]
fn subtitles_become_the_last_track() {
    let input = TestFile::new(&progressive(&[video(30), aac_track(&tone(48_000, |_| -20.0), 0)]));
    let file = text_file(TWO_LINES);
    let (report, output) = succeed(&input, &["--subtitles", file.path(), "--language", "jpn"]);
    let movie = Movie::open(output.path()).unwrap();
    assert_eq!(movie.tracks.iter().map(|track| track.id).collect::<Vec<_>>(), [1, 2, 3]);
    assert_eq!(lines(&movie, 2), [(100, 400, "bold one".to_string()), (500, 1000, "字幕".to_string())]);
    let styles = read_sample(&samples(&movie, 2)[1]).unwrap().styles;
    assert_eq!(styles, [(0..4, BOLD)]);
    let stated = "\"syntax\":\"subrip\",\"language\":\"jpn\",\"enabled\":true,\"cues\":2,\"left_out\":0,\"shortened\":1";
    assert!(report.contains(&stated.replace(",", ", ")), "{report}");
    let actions = report.split("\"action\":\"").skip(1).map(|rest| rest.split('"').next().unwrap());
    assert_eq!(actions.collect::<Vec<_>>(), ["copied", "copied", "added"]);
    // Five bits for each letter.
    let mdhd = movie.tracks[2].mdia.iter().find(|b| &b.typ == b"mdhd").unwrap();
    assert_eq!(movie.moov[mdhd.end - 4..mdhd.end], [0x2A, 0x0E, 0, 0]);
    // At the bottom of 320 x 180.
    assert_eq!(movie.display(2).unwrap(), ([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 153.0, 1.0], 320.0, 27.0));
    let old = Movie::open(input.path()).unwrap();
    assert_eq!((samples(&old, 0), samples(&old, 1)), (samples(&movie, 0), samples(&movie, 1)));

    // Another one joins its group, and does not appear on top of it.
    let other = text_file("WEBVTT\n\n00:00.200 --> 00:00.300\n<i>two</i>\n");
    let (report, output) = succeed(&output, &["--subtitles", other.path()]);
    assert!(report.contains("\"enabled\":false") && report.contains("\"syntax\":\"webvtt\""), "{report}");
    let movie = Movie::open(output.path()).unwrap();
    assert_eq!(lines(&movie, 3), [(200, 300, "two".to_string())]);
    assert_eq!(read_sample(&samples(&movie, 3)[1]).unwrap().styles, [(0..3, ITALIC)]);
    let group = |track: usize| {
        let b = movie.tracks[track].trak.iter().find(|b| &b.typ == b"tkhd").unwrap();
        let fields = &movie.moov[b.body_start..b.end];
        let at = if fields[0] == 1 { 46 } else { 34 };
        (fields[3] & 1, i16::from_be_bytes([fields[at], fields[at + 1]]))
    };
    assert_eq!([group(2), group(3)], [(1, 1), (0, 1)]);
}

/// The picture of a phone lies on its side in the file.
#[test]
fn subtitles_lie_at_the_bottom_of_the_picture_as_it_is_shown() {
    let mut file = progressive(&[video(30)]);
    let matrix = inside(&file, b"tkhd") + 40;
    for (i, value) in [0, NORMAL, 0, NORMAL.wrapping_neg(), 0, 0, 180 << 16, 0, 1 << 30].into_iter().enumerate() {
        put(&mut file, matrix + 4 * i, value);
    }
    let (_, output) = succeed(&TestFile::new(&file), &["--subtitles", text_file(TWO_LINES).path()]);
    let ([a, .., x, y, _], width, height) = Movie::open(output.path()).unwrap().display(1).unwrap();
    assert_eq!((a, x, y, width, height), (1.0, 0.0, 272.0, 180.0, 48.0));

    // The matrix of the movie applies to all tracks. This one turns the picture
    // back and makes it half as large.
    let movie = inside(&file, b"mvhd") + 36;
    let half = NORMAL / 2;
    for (i, value) in [0, half.wrapping_neg(), 0, half, 0, 0, 10 << 16, 100 << 16, 1 << 30].into_iter().enumerate() {
        put(&mut file, movie + 4 * i, value);
    }
    let (_, output) = succeed(&TestFile::new(&file), &["--subtitles", text_file(TWO_LINES).path()]);
    let movie = Movie::open(output.path()).unwrap();
    assert_eq!(movie.display(0).unwrap().0, [0.5, 0.0, 0.0, 0.0, 0.5, 0.0, 10.0, 10.0, 1.0]);
    assert_eq!(movie.display(1).unwrap(), ([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 10.0, 86.5, 1.0], 160.0, 14.0));
}

/// Wherever `moov` lies, and however the file describes its samples, the output
/// plays the same.
#[test]
fn the_layout_of_the_input_does_not_matter() {
    let tracks = [video(30), aac_track(&tone(48_000, |_| -30.0), 0)];
    let plain = progressive(&tracks);
    let file = text_file(TWO_LINES);
    let arguments = ["--loudness", "-20", "--subtitles", file.path()];
    let (report, expected) = succeed(&TestFile::new(&plain), &arguments);
    assert!(report.contains("\"faststart\":true"));

    // The last box goes on up to the end of the file.
    let mut open = plain.clone();
    let moov = inside(&open, b"moov") - 8;
    put(&mut open, moov, 0);
    // With `moov` in front of the data.
    let first = succeed(&TestFile::new(&plain), &["--gain", "0"]).1.read();
    // With some bytes behind the last box.
    let rest = [&plain[..], &[0; 5]].concat();
    // In a fragment for each track.
    let from = |track: &TestTrack| {
        let rows = track.samples.iter().flat_map(|s| [s.duration, s.size, if s.sync { 0x0200_0000 } else { 0x0101_0000 }, s.shift as u32]);
        (track.samples.len() as u32, words(&rows.collect::<Vec<_>>()))
    };
    let runs = [from(&tracks[0]), from(&tracks[1])];
    let mut fragmented = initialization(&tracks, &[[1, 0, 0, 0]; 2]);
    let sizes = [0, tracks[0].data().len() as u32];
    let traf = |size: u32| {
        let one = |i: usize| {
            let trun = full(b"trun", 1, 0xF01, &[&words(&[runs[i].0, size + 8 + sizes[i]]), &runs[i].1[..]].concat());
            boxed(b"traf", &[full(b"tfhd", 0, 0x20000, &words(&[i as u32 + 1])), full(b"tfdt", 0, 0, &[0; 4]), trun].concat())
        };
        vec![one(0), one(1)]
    };
    fragmented.extend(moof(traf));
    fragmented.extend(boxed(b"mdat", &tracks.iter().flat_map(TestTrack::data).collect::<Vec<_>>()));

    let expected = Movie::open(expected.path()).unwrap();
    for (name, file) in [("open", open), ("first", first), ("rest", rest), ("fragmented", fragmented)] {
        let (_, output) = succeed(&TestFile::new(&file), &arguments);
        let movie = Movie::open(output.path()).unwrap();
        assert_eq!(movie.tracks.len(), 3, "{name}");
        for track in 0..3 {
            assert_eq!(samples(&movie, track), samples(&expected, track), "{name}: track {track}");
            let times = |movie: &Movie| movie.timeline(track, movie.clock).shown().map(|s| (s.start, s.end)).collect::<Vec<_>>();
            assert_eq!(times(&movie), times(&expected), "{name}: track {track}");
        }
    }
}

#[test]
fn what_cannot_be_done_is_refused_before_the_work() {
    let sound = aac_track(&tone(48_000, |_| -30.0), 0);
    let [both, no_sound, no_picture] = [vec![video(30), sound.clone()], vec![video(30)], vec![sound]].map(|tracks| TestFile::new(&progressive(&tracks)));
    let good = text_file(TWO_LINES);
    fail(&no_sound, &["--gain", "1"], "no_audio_track", "");
    fail(&no_picture, &["--subtitles", good.path()], "no_video_track", "");
    fail(&both, &["--gain", "1", "--sound-bit-rate", "1000"], "invalid_request", "");
    fail(&both, &["--gain", "1", "--true-peak", "0.1"], "invalid_range", "--true-peak");
    fail(&both, &["--gain", "1", "--true-peak", "-1", "--limiter", "-0.1"], "invalid_range", "--limiter");
    fail(&both, &["--loudness", "nan"], "invalid_range", "--loudness");
    fail(&both, &["--gain", "inf"], "invalid_range", "--gain");
    let late = text_file(&TWO_LINES.replace("00:00:00,500", "00:00:01,000"));
    fail(&both, &["--subtitles", late.path()], "range_out_of_bounds", "line 6 of the subtitle file");
    fail(&both, &["--subtitles", text_file("1\nnothing\n").path()], "invalid_subtitles", "line");
    fail(&both, &["--subtitles", TestFile::new(b"1\n00:00:00,100 --> 00:00:00,400\n\x8E\x9A\x96\x8B\n").path()], "unsupported_text_encoding", "");
    fail(&both, &["--subtitles", "/nowhere/at-all.srt"], "file_not_found", "");
}

#[test]
fn neither_the_input_nor_the_subtitle_file_is_overwritten() {
    let input = TestFile::new(&progressive(&[video(30)]));
    let file = text_file(TWO_LINES);
    for output in [&input, &file] {
        let before = output.read();
        let result = run(&[input.path(), "--subtitles", file.path(), "--overwrite", "--output", output.path()]);
        let error = String::from_utf8(result.stderr).unwrap();
        assert!(result.status.code() == Some(1) && error.contains("output_is_input"), "{error}");
        assert_eq!(output.read(), before);
    }
    let other = TestFile::new(b"mine");
    let result = run(&[input.path(), "--subtitles", file.path(), "--output", other.path()]);
    assert!(String::from_utf8(result.stderr).unwrap().contains("output_exists"));
    assert_eq!(other.read(), b"mine");
}

#[test]
fn a_request_that_makes_no_sense_is_a_usage_error() {
    let requests = [
        &[][..],
        &["--true-peak", "-1"],
        &["--track", "1"],
        &["--sound-bit-rate", "128000"],
        &["--language", "jpn"],
        &["--gain", "1", "--language", "jpn"],
        &["--gain", "1", "--loudness", "-20"],
        &["--gain", "loud"],
        &["--gain", "1", "--limiter", "3"],
        &["--gain"],
        &["--subtitles", "a.srt", "--true-peak", "-1"],
        &["--subtitles", "a.srt", "--language", "Japanese"],
        &["--gain", "1", "--unknown"],
        &["--size", "wide"],
        &["--size", "x"],
        &["--size", "640"],
        &["--size", "640x-2"],
        &["--size", "640x360x2"],
        &["--size", "640x", "--track", "1"],
        &["--qp", "fine"],
        &["--qp", "-1"],
        &["--draw-subtitles", "a.srt"],
        &["--font", "a.ttf"],
        &["--gain", "1", "--font-number", "2"],
        &["--draw-subtitles", "a.srt", "--font", "a.ttf", "--font-number", "one"],
        &["--draw-subtitles", "a.srt", "--font", "a.ttf", "--language", "jpn"],
    ];
    for request in requests {
        let result = run(&[&["in.mp4", "--output", "out.mp4"], request].concat());
        let error = String::from_utf8(result.stderr).unwrap();
        assert_eq!((result.status.code(), error.lines().count(), result.stdout.len()), (Some(2), 1, 0), "{request:?}: {error}");
    }
}
