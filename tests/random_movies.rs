//! Small movies with random times and edit lists. remux, cut, extract and join
//! have to be able to copy each of them: their exit verification accepts an
//! output only if it shows the same as the inputs.

use std::process::Command;

// Not every test program needs all of it.
#[allow(dead_code)]
#[path = "../src/test_files.rs"]
mod test_files;
use test_files::*;

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let x = self.0 ^ (self.0 >> 31);
        x.wrapping_mul(0x9E3779B97F4A7C15) >> 24
    }

    fn below(&mut self, limit: u64) -> u64 {
        self.next() % limit
    }

    fn one<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.below(of.len() as u64) as usize]
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

/// An edit list for media of `length` units. Many edits end at the end of the
/// media, or next to it.
fn edits(r: &mut Random, movie: u32, media: u32, length: u64) -> Vec<(u32, i32, u32)> {
    if r.chance(30) {
        return Vec::new();
    }
    let scaled = |units: u64| (units as u128 * movie as u128 / media as u128).min(u32::MAX as u128 / 8) as u32;
    let mut list = Vec::new();
    for _ in 0..r.one(&[1u64, 1, 1, 2, 2, 3, 4]) {
        let from = match r.below(5) {
            0 | 1 => 0,
            2 => length,
            3 => r.below(length + 1),
            _ => r.below(length + 1).min(3),
        };
        let rest = length.saturating_sub(from);
        let size = match r.below(6) {
            0 | 1 => scaled(rest),
            2 => scaled(rest).saturating_add(1),
            3 => scaled(r.below(rest + 1)),
            4 => scaled(rest).saturating_mul(2),
            _ => scaled(rest).saturating_sub(1),
        };
        if r.chance(25) {
            list.push((scaled(r.below(length + 1)), -1, NORMAL));
        }
        list.push((size, from.min(i32::MAX as u64) as i32, NORMAL));
    }
    list
}

/// A file with pictures, and with sound if `sound_scale` is there.
fn movie(r: &mut Random, video_scale: u32, sound_scale: Option<u32>, with_subtitles: bool) -> Vec<u8> {
    let scale = r.one(&[1000, 600, 48000, 90000, 1, 24, 44100, u32::MAX, 12345, 4_294_967_291]);
    let count = r.one(&[1usize, 1, 2, 3, 4, 8, 9, 12]);
    let step = (video_scale / r.one(&[10, 25, 30, 24])).max(1);
    // Without composition offsets, with those of B pictures, or with any.
    let shape = r.below(3);
    let without_duration = r.one(&[0u64, 0, 0, 15]);
    let mut pictures = TestTrack { timescale: video_scale, ..video(count) };
    for (i, s) in pictures.samples.iter_mut().enumerate() {
        s.duration = match r.chance(without_duration) {
            true => 0,
            false if r.chance(5) => step.saturating_mul(3) / 2 + 1,
            false => step,
        };
        s.shift = match shape {
            0 => 0,
            1 => [step, step + step / 2, step / 2, step][i % 4] as i32,
            _ => r.below(3 * step as u64 + 1) as i32,
        };
        s.sync = i == 0 || r.chance(30);
    }
    if r.chance(60) {
        pictures.samples[count - 1].duration = 0;
    }
    let length = |track: &TestTrack| track.samples.iter().map(|s| s.duration as u64).sum();
    pictures.edits = edits(r, scale, video_scale, length(&pictures));
    let mut tracks = vec![pictures];
    if let Some(timescale) = sound_scale {
        let mut frames = TestTrack { timescale, ..sound(1 + r.below(20) as usize) };
        if r.chance(20) {
            frames.samples.last_mut().unwrap().duration = 0;
        }
        frames.edits = edits(r, scale, timescale, length(&frames));
        tracks.push(frames);
    }
    if with_subtitles {
        // Numbers of its own, so that the other tracks stay as they are.
        let mut r = Random(r.0 ^ 0x5EED);
        let count = 1 + r.below(5) as usize;
        let durations: Vec<u32> = (0..count).map(|_| r.one(&[0u32, 1, 40, 333, 500])).collect();
        let mut lines = subtitles(&durations);
        // The same in all inputs of a join.
        lines.timescale = [1000, 600, 90000, 25][video_scale as usize % 7 % 4];
        lines.edits = edits(&mut r, scale, lines.timescale, length(&lines));
        tracks.push(lines);
    }
    let mut file = progressive(&tracks);
    let at = inside(&file, b"mvhd") + 12;
    put(&mut file, at, scale);
    file
}

/// Runs a component. Returns the code of the error, or nothing.
fn run(program: &str, path: &str, arguments: &[&str]) -> String {
    let output = TestFile::new(&[]);
    let result = Command::new(path)
        .args(arguments)
        .args(["--overwrite", "--output", output.path()])
        .env_remove("OMVA_USAGE_LOG")
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&result.stderr);
    match result.status.code() {
        Some(0) => String::new(),
        Some(1) => error.split("\"code\":\"").nth(1).and_then(|c| c.split('"').next()).unwrap_or("no error").to_string(),
        code => panic!("{program} ended with {code:?}: {error}"),
    }
}

/// The runs that `seed` stands for, with their answers.
fn answers(seed: u64, with_subtitles: bool) -> Vec<(String, String)> {
    let mut r = Random(seed.wrapping_mul(7919) + 17);
    (0..5).for_each(|_| _ = r.next());
    let video_scale = r.one(&[15360, 1000, 600, 30000, 24000, 10, 90000, 44100, 1_000_000, u32::MAX, 25]);
    let sound_scale = r.one(&[48000, 44100, 8000, 1000, 22050]);
    let sound_scale = r.chance(60).then_some(sound_scale);
    let files: Vec<TestFile> =
        (0..1 + r.below(3)).map(|_| TestFile::new(&movie(&mut r, video_scale, sound_scale, with_subtitles))).collect();
    let paths: Vec<&str> = files.iter().map(|f| f.path()).collect();

    let mut answers = Vec::new();
    let mut note = |name: String, code: String| answers.push((name, code));
    note("remux".to_string(), run("remux", env!("CARGO_BIN_EXE_remux"), &paths[..1]));
    note("extract".to_string(), run("extract", env!("CARGO_BIN_EXE_extract"), &paths[..1]));
    let length = r.one(&[100_000, 400_000, 1_500_000]);
    for _ in 0..3 {
        // In microseconds.
        let start = if r.chance(30) { 0 } else { r.below(length) };
        let end = r.chance(70).then(|| start + 1 + r.below(length));
        let time = |time: u64| format!("{}", time as f64 / 1e6);
        let mut arguments = vec!["--start".to_string(), time(start)];
        arguments.extend(end.iter().flat_map(|&end| ["--end".to_string(), time(end)]));
        for lead_in in ["hide", "show"] {
            let all: Vec<&str> = [paths[0], "--lead-in", lead_in].into_iter().chain(arguments.iter().map(String::as_str)).collect();
            note(format!("cut {}", all[1..].join(" ")), run("cut", env!("CARGO_BIN_EXE_cut"), &all));
        }
    }
    // They end behind any movie. The first one may begin there too.
    let lines = TestFile::new(b"1\n00:00:00,000 --> 00:00:00,050\nfirst\n\n2\n00:00:00,020 --> 99:00:00,000\nsecond\n");
    note("convert".to_string(), run("convert", env!("CARGO_BIN_EXE_convert"), &[paths[0], "--subtitles", lines.path()]));
    if paths.len() > 1 {
        note("join".to_string(), run("join", env!("CARGO_BIN_EXE_join"), &paths));
    }
    answers
}

#[test]
fn every_movie_can_be_copied() {
    // Each of these was once refused, although nothing is wrong with it.
    let known = [
        // A picture is shown longer than the copied samples state, and that not
        // in the last piece.
        56, 85, 166,
        // A joint lies within a unit of the media timescale.
        78, 210, 354, 2730,
        // The next piece goes on with the same picture.
        658, 733, 908,
        // A last picture without a duration, seen or not.
        5, 12, 18, 22, 329, 472, 1038, 1571, 2381, 2521, 2584, 2903, 3431,
    ];
    let mut done = 0;
    for seed in known.into_iter().chain(100_000..100_040) {
        let runs = [false, true].into_iter().flat_map(|with_subtitles| {
            let named = move |(name, code)| (if with_subtitles { format!("{name} with subtitles") } else { name }, code);
            answers(seed, with_subtitles).into_iter().map(named)
        });
        for (name, code) in runs {
            let is_right = match code.as_str() {
                "" => true,
                // The range contains nothing, or less than a unit.
                "invalid_range" => name.starts_with("cut"),
                "range_out_of_bounds" => name.starts_with("cut") || name.starts_with("convert"),
                "no_audio_track" => name.starts_with("extract"),
                // The sum of the lengths does not fit into its field.
                "unsupported_format" => name.starts_with("join"),
                _ => false,
            };
            assert!(is_right, "seed {seed}: {name}: {code}");
            done += code.is_empty() as usize;
        }
    }
    assert!(done > 300, "only {done} runs wrote a file");
}
