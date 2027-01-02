//! The part of convert that writes the pictures as an animation: GIF, APNG or WebP.
//! Specification: docs/convert-spec.md, §11.

use super::pictures::Change;
use omva::animation_writers::{apng, Animation, Format, Frame};
use omva::input::read_file;
use omva::math::log10;
use omva::movie::Movie;
use omva::mux::{self, passed, Check, Options, Report, Section, Stream, Value, Written};
use omva::output::{write_failed, Temporary};
use omva::{gif, unsupported, webp, PErr, R};
use std::io::Write;

/// All pictures together have no more pixels than this. They are kept until all are there,
/// and the readers of these formats have the same limit.
const MOST_PIXELS: usize = 1 << 26;

/// The picture with the greatest error has at least this PSNR in decibels. 256 colours that
/// are chosen for a picture of pure noise still reach more.
const WORST: f64 = 15.0;

/// What the name of the output asks for.
pub fn format_of(output: &str) -> Option<Format> {
    let name = output.rsplit(['/', '\\']).next().unwrap_or_default();
    match name.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
        "gif" => Some(Format::Gif { dither: true }),
        "apng" => Some(Format::Apng),
        "webp" => Some(Format::Webp),
        _ => None,
    }
}

fn name(format: Format) -> &'static str {
    match format {
        Format::Gif { .. } => "gif",
        Format::Apng => "apng",
        Format::Webp => "webp",
    }
}

/// When the pictures begin, and when the last one ends, in units of a second.
struct Times {
    starts: Vec<u64>,
    end: u64,
    timescale: u32,
    /// The greatest distance from the times of the movie, in seconds.
    moved: f64,
}

/// The times as the format can state them. `shown` are those of the movie in seconds, and
/// `exact` the durations in units of a timescale, which may not fit to them.
fn times(shown: &[(f64, f64)], exact: (&[u32], u32), slack: f64, format: Format) -> R<Times> {
    let Some(&(first, _)) = shown.first() else { return Err(unsupported("no_video_track", "the movie shows no picture")) };
    let end = shown[shown.len() - 1].1 - first;
    let (durations, units) = exact;
    let mut at = 0u64;
    let mut starts: Vec<u64> = Vec::new();
    for &duration in durations {
        starts.push(at);
        at += duration as u64;
    }
    let is_near = |ticks: u64, seconds: f64| (ticks as f64 / units as f64 - seconds).abs() <= slack;
    let fits = starts.len() == shown.len() && starts.iter().zip(shown).all(|(&start, shown)| is_near(start, shown.0 - first)) && is_near(at, end);
    let (starts, end, units) = match fits {
        true => (starts, at, units),
        false => {
            let ticks = |seconds: f64| (seconds * 1e6).round() as u64;
            (shown.iter().map(|shown| ticks(shown.0 - first)).collect(), ticks(end), 1_000_000)
        }
    };
    // APNG states each duration as a fraction of two numbers of 16 bits.
    let is_fraction = |duration: u64| {
        let (mut a, mut b) = (duration, units as u64);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        duration / a.max(1) <= 65535 && units as u64 / a.max(1) <= 65535
    };
    let ends = || starts.iter().skip(1).chain([&end]);
    let timescale = match format {
        Format::Gif { .. } => 100,
        Format::Apng if starts.iter().zip(ends()).all(|(start, end)| is_fraction(end.saturating_sub(*start))) => units,
        _ => 1000,
    };
    let rounded = |time: u64| ((time as u128 * timescale as u128 * 2 + units as u128) / (2 * units as u128)) as u64;
    let moved = |time: u64| (rounded(time) as f64 / timescale as f64 - time as f64 / units as f64).abs();
    let moved = starts.iter().chain([&end]).map(|&time| moved(time)).fold(0.0, f64::max);
    let (starts, end): (Vec<u64>, u64) = (starts.iter().map(|&start| rounded(start)).collect(), rounded(end));
    if starts.len() > 1 {
        let all = starts.iter().zip(starts.iter().skip(1).chain([&end]));
        let shortest = all.map(|(start, end)| end.saturating_sub(*start)).min().unwrap_or(0);
        if shortest * 100 <= timescale as u64 {
            let most = if timescale == 100 { 50 } else { 90 };
            let message = format!(
                "a picture would be shown for {:.3} s, and programs show pictures of 0.01 s and less ten times as long; --rate {most} or less avoids it",
                shortest as f64 / timescale as f64
            );
            return Err(unsupported("unsupported_format", &message));
        }
    }
    Ok(Times { starts, end, timescale, moved })
}

/// An animation as it is read from the file: the size, how often it is played with 0 for
/// without end, and the pictures with the moments at which they begin and the last one ends,
/// in 1/`timescale` seconds.
struct Found {
    size: (usize, usize),
    plays: u32,
    ends: Vec<f64>,
    pictures: Vec<Vec<u8>>,
}

fn read(data: &[u8], format: Format) -> R<Found> {
    let ended = |durations: &mut dyn Iterator<Item = f64>| {
        durations.scan(0.0, |at, duration| { *at += duration; Some(*at) }).collect::<Vec<f64>>()
    };
    Ok(match format {
        Format::Gif { .. } => {
            let image = gif::decode(data)?;
            let plays = match image.loops { None => 1, Some(0) => 0, Some(more) => more as u32 + 1 };
            let ends = ended(&mut image.frames.iter().map(|frame| frame.delay_cs as f64 / 100.0));
            Found { size: (image.width, image.height), plays, ends, pictures: image.frames.into_iter().map(|frame| frame.rgba).collect() }
        }
        Format::Apng => {
            let image = apng::decode(data)?;
            let seconds = |[above, below]: [u16; 2]| above as f64 / if below == 0 { 100.0 } else { below as f64 };
            let ends = ended(&mut image.frames.iter().map(|frame| seconds(frame.delay)));
            Found { size: (image.width, image.height), plays: image.plays.unwrap_or(1), ends, pictures: image.frames.into_iter().map(|frame| frame.pixels).collect() }
        }
        Format::Webp => {
            let image = webp::decode(data)?;
            let ends = ended(&mut image.frames.iter().map(|frame| frame.duration_ms as f64 / 1000.0));
            Found { size: (image.width, image.height), plays: image.loops.unwrap_or(1) as u32, ends, pictures: image.frames.into_iter().map(|frame| frame.rgba).collect() }
        }
    })
}

/// The sum of the squared errors of R, G and B. What is transparent in both has none.
fn error(a: &[u8], b: &[u8]) -> Option<u64> {
    let pixels = a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0);
    let mut sum = 0;
    for (a, b) in pixels {
        if a[3] != b[3] {
            return None;
        }
        if a[3] > 0 {
            sum += (0..3).map(|i| (a[i].abs_diff(b[i]) as u64).pow(2)).sum::<u64>();
        }
    }
    Some(sum)
}

/// Write what `change` makes of the pictures of `movie`. `plays` is 0 for an animation that
/// begins again without end.
pub fn run(options: &Options, inputs: &[Movie], change: &Change, format: Format, plays: u32) -> R<Report> {
    let movie = &inputs[0];
    let (width, height) = change.size();
    let (wide, high) = (width as usize, height as usize);
    let shots = change.shots();
    let count = shots.len();
    if count > 65536 || wide.saturating_mul(high).saturating_mul(count) > MOST_PIXELS {
        let message = format!(
            "an animation can have 65536 pictures and {MOST_PIXELS} pixels in all of them together, but these are {count} with {width}x{height}; \
             --size or --fit makes them smaller, --rate takes fewer of them, and cut takes a part of the movie"
        );
        return Err(unsupported("unsupported_format", &message));
    }
    let shown: Vec<(f64, f64)> = shots.iter().map(|shot| (shot.start, shot.end)).collect();
    let durations: Vec<u32> = shots.iter().map(|shot| shot.duration).collect();
    let slack = 1.001 / movie.timescale as f64;
    let times = times(&shown, (&durations, change.timescale()), slack, format)?;

    let mut not_carried_over = Vec::new();
    for (index, track) in movie.tracks.iter().enumerate().filter(|(index, _)| *index != change.track) {
        let kind = if track.kind == "audio" { "sound" } else { track.kind };
        not_carried_over.push(format!("moov/trak[{}] ({kind}, track {index})", track.number));
    }
    not_carried_over.extend(mux::other_boxes(movie));
    let first = shown[0].0;
    if first > slack {
        not_carried_over.push(format!("moov/trak[{}]/edts (the pictures begin {first:.3} s after the start)", movie.tracks[change.track].number));
    }
    let pause = shown.windows(2).map(|two| two[1].0 - two[0].1).fold(0.0, f64::max);
    if pause > slack.max(0.001) {
        let message = format!("moov/trak[{}]/edts (a pause of {pause:.3} s, during which the picture before it stays)", movie.tracks[change.track].number);
        not_carried_over.push(message);
    }

    let mut frames = Vec::with_capacity(count);
    change.shown(|rgba, number| {
        frames.push(Frame { start: times.starts[number], rgba });
        Ok(())
    })?;
    let animation = Animation { width: wide, height: high, timescale: times.timescale, end: times.end, plays, frames };
    let data = animation.encode(format)?;

    let file = Temporary::create(&options.output)?;
    (&file.file).write_all(&data).map_err(write_failed)?;
    let size = data.len() as u64;
    drop(data);

    // What is in the file now, compared with the pictures, which are made once more: a mistake
    // in the memory or in the order would show as well.
    let data = read_file(&file.path)?;
    let found = read(&data, format)?;
    let mut checks = Vec::new();
    let mut check = |name: &str, expected: String, actual: String| checks.push(Check { name: name.to_string(), ok: expected == actual, expected, actual });
    check("output.size", size.to_string(), data.len().to_string());
    drop(data);
    check("animation.size", format!("{width}x{height}"), format!("{}x{}", found.size.0, found.size.1));
    check("animation.plays", plays.to_string(), found.plays.to_string());
    check("animation.pictures", count.to_string(), found.pictures.len().to_string());
    let ends: Vec<f64> = times.starts.iter().skip(1).chain([&times.end]).map(|&time| time as f64 / times.timescale as f64).collect();
    let same = ends.iter().zip(&found.ends).filter(|(a, b)| (*a - *b).abs() < 1e-6).count();
    check("animation.times", count.to_string(), same.to_string());
    let (mut errors, mut greatest, mut number, mut kept) = (0, 0, 0, 0);
    change.shown(|rgba, _| {
        let difference = found.pictures.get(number).and_then(|picture| error(&rgba, picture));
        number += 1;
        kept += difference.is_some() as usize;
        errors += difference.unwrap_or(0);
        greatest = greatest.max(difference.unwrap_or(0));
        Ok(())
    })?;
    check("animation.transparency", count.to_string(), kept.to_string());
    let values = (wide * high * 3) as f64;
    let psnr = |errors: u64, pictures: usize| 10.0 * log10(65025.0 * values * pictures as f64 / errors as f64);
    match format {
        Format::Gif { .. } => checks.push(Check {
            name: "animation.colors".to_string(),
            ok: greatest == 0 || psnr(greatest, 1) >= WORST,
            expected: format!("at least {WORST:.1} dB in each picture"),
            actual: if greatest == 0 { "the same".to_string() } else { format!("{:.2} dB", psnr(greatest, 1)) },
        }),
        _ => check("animation.colors", "0".to_string(), errors.to_string()),
    }
    let checks = passed(checks)?;
    file.put_in_place(&options.output, options.overwrite)?;

    let level = |errors: u64, pictures: usize| if errors == 0 { Value::Nothing } else { Value::Plain(format!("{:.2}", psnr(errors, pictures))) };
    let section = Section {
        name: "animation",
        element: "animation",
        fields: vec![
            ("format", name(format).into()),
            ("size", format!("{width}x{height}").as_str().into()),
            ("pictures", count.into()),
            ("plays", if plays == 0 { Value::Nothing } else { Value::from(plays as u64) }),
            ("is_endless", (plays == 0).into()),
            ("is_lossless", (errors == 0).into()),
            ("psnr_db", level(errors, count)),
            ("lowest_psnr_db", level(greatest, 1)),
            ("moved_by_at_most", Value::Plain(format!("{:.6}", times.moved))),
        ],
        row_per_field: false,
    };
    let duration = times.end as f64 / times.timescale as f64;
    let streams = vec![Stream { codec: name(format).to_string(), kind: "video", samples: count, duration }];
    let written = Written { size, streams, checks, not_carried_over };
    let sections = [change.drawn_section(), Some(section)].into_iter().flatten();
    let mut report = Report::new("convert", options, inputs, [change.section(None)].into_iter().chain(sections), written);
    report.add_to_streams("action", [Value::from("encoded")].into_iter());
    Ok(report)
}

/// What an animation has no place for.
pub fn refuse(what: &str) -> PErr {
    PErr::new("invalid_argument", "invalid_request", format!("{what} cannot be used for GIF, APNG and WebP, which have neither sound nor subtitles"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIF: Format = Format::Gif { dither: true };

    fn even(count: usize, duration: u32, units: u32) -> (Vec<(f64, f64)>, Vec<u32>) {
        let at = |number: usize| 2.0 + number as f64 * duration as f64 / units as f64;
        ((0..count).map(|number| (at(number), at(number + 1))).collect(), vec![duration; count])
    }

    #[test]
    fn times_are_rounded_each_for_itself() {
        // 30000/1001 pictures per second. The rounding does not add up.
        let (shown, durations) = even(300, 1001, 30000);
        let gif = times(&shown, (&durations, 30000), 1e-3, GIF).ok().unwrap();
        assert_eq!((gif.timescale, &gif.starts[..4], gif.starts[299], gif.end), (100, &[0, 3, 7, 10][..], 998, 1001));
        assert!(gif.moved <= 0.005 && gif.moved > 0.004);
        let webp = times(&shown, (&durations, 30000), 1e-3, Format::Webp).ok().unwrap();
        assert_eq!((webp.timescale, &webp.starts[..3], webp.end), (1000, &[0, 33, 67][..], 10010));
        let apng = times(&shown, (&durations, 30000), 1e-3, Format::Apng).ok().unwrap();
        assert_eq!((apng.timescale, &apng.starts[..3], apng.end, apng.moved), (30000, &[0, 1001, 2002][..], 300300, 0.0));
    }

    #[test]
    fn times_that_programs_would_change_are_refused() {
        for (rate, format, is_good) in [(50, GIF, true), (60, GIF, false), (90, Format::Webp, true), (100, Format::Webp, false), (100, Format::Apng, false)] {
            let (shown, durations) = even(20, 1, rate);
            assert_eq!(times(&shown, (&durations, rate), 1e-3, format).is_ok(), is_good, "{rate}");
        }
        // One picture alone does not change, however long it is shown.
        let (shown, durations) = even(1, 1, 200);
        assert!(times(&shown, (&durations, 200), 1e-3, GIF).is_ok());
    }

    #[test]
    fn a_pause_counts_for_the_picture_before_it() {
        let shown = [(1.0, 1.5), (3.0, 3.5)];
        let all = times(&shown, (&[500, 500], 1000), 1e-3, Format::Apng).ok().unwrap();
        let seconds = |time: u64| time as f64 / all.timescale as f64;
        assert_eq!((seconds(all.starts[1]), seconds(all.end)), (2.0, 2.5));
    }

    #[test]
    fn errors_of_pixels_that_nobody_sees_do_not_count() {
        assert_eq!(error(&[1, 2, 3, 0, 5, 5, 5, 255], &[9, 9, 9, 0, 5, 7, 4, 255]), Some(5));
        assert_eq!(error(&[1, 2, 3, 0], &[1, 2, 3, 255]), None);
    }
}
