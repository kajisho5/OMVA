//! Subtitles that become a part of the pictures. The font has shapes that are known, so
//! the test knows for every place of the picture what has to be there.

use super::pictures::{decoded, grey, grey_track, shown, with_box, Stream};
use super::*;
use omva::h264::{ColorInfo, DecodedFrame};

/// The rectangles of a character, in thousandths of the size, and how far the next one
/// is away.
fn shape(character: char) -> (&'static [[f64; 4]], f64) {
    match character {
        ' ' => (&[], 400.0),
        'L' => (&[[100.0, 0.0, 250.0, 700.0], [100.0, 0.0, 600.0, 150.0]], 700.0),
        'l' => (&[[50.0, 0.0, 125.0, 350.0], [50.0, 0.0, 300.0, 75.0]], 350.0),
        _ => (&[[100.0, 0.0, 900.0, 800.0]], 1000.0),
    }
}

/// How the pictures are stored and shown: where a place in samples lies in the shown
/// picture, and the size of that.
struct Shown {
    size: (f64, f64),
    place: fn(f64, f64) -> (f64, f64),
}

/// The brightness that a sample has to have. Its parts are looked at one by one.
fn brightness(x: usize, y: usize, shown: &Shown, lines: &[&str], (grey, white, black): (f64, f64, f64)) -> f64 {
    const PARTS: usize = 6;
    let (width, height) = shown.size;
    let size = 0.055 * height.min(0.75 * width);
    let of_part = |part: usize| {
        let at = |number: usize| (number as f64 + 0.5) / PARTS as f64;
        let (x, y) = (shown.place)(x as f64 + at(part % PARTS), y as f64 + at(part / PARTS));
        let mut near = f64::INFINITY;
        for (number, line) in lines.iter().enumerate() {
            let baseline = 0.95 * height - 0.22 * size - (lines.len() - 1 - number) as f64 * 1.3 * size;
            let mut left = (width - line.chars().map(|c| shape(c).1).sum::<f64>() / 1000.0 * size) / 2.0;
            for character in line.chars() {
                let (rectangles, advance) = shape(character);
                let (across, up) = ((x - left) / size * 1000.0, (baseline - y) / size * 1000.0);
                for [x0, y0, x1, y1] in rectangles {
                    let (dx, dy) = (f64::max(x0 - across, across - x1).max(0.0), f64::max(y0 - up, up - y1).max(0.0));
                    near = near.min((dx * dx + dy * dy).sqrt());
                }
                left += advance / 1000.0 * size;
            }
        }
        match near {
            0.0 => white,
            near if near <= 70.0 => black,
            _ => grey,
        }
    };
    (0..PARTS * PARTS).map(of_part).sum::<f64>() / (PARTS * PARTS) as f64
}

fn check_letters(frame: &DecodedFrame, shown: &Shown, lines: &[&str], colors: (f64, f64, f64)) {
    let (width, height) = (frame.width as usize, frame.height as usize);
    let (mut sum, mut worst, mut count) = (0.0, (0.0, 0, 0), 0);
    for (x, y) in (0..width * height).map(|i| (i % width, i / width)) {
        let expected = brightness(x, y, shown, lines, colors);
        let is_drawn = expected != colors.0;
        let away = (frame.planes[0].data[y * width + x] as f64 - expected).abs();
        assert!(is_drawn || away < 12.0, "{x}, {y}: {away} away from the grey");
        if is_drawn {
            (sum, count) = (sum + away, count + 1);
            worst = if away > worst.0 { (away, x, y) } else { worst };
        }
    }
    let mean = sum / count as f64;
    assert!(count > 300 && mean < 5.0 && worst.0 < 45.0, "{lines:?}: {count} samples, {mean} away, at most {worst:?}");
}

/// A subtitle file that shows a text all the time.
fn always(text: &str) -> TestFile {
    text_file(&format!("1\n00:00:00,000 --> 00:00:10,000\n{text}\n"))
}

fn draw<'a>(text: &'a TestFile, font: &'a TestFile, more: &[&'a str]) -> Vec<&'a str> {
    [&["--draw-subtitles", text.path(), "--font", font.path()], more].concat()
}

/// Turned by right angles, mirrored, with samples that are not square, and with a new
/// size.
#[test]
fn letters_lie_at_the_bottom_of_the_picture_as_it_is_shown() {
    let (font_file, text) = (TestFile::new(&font().file()), always("LL字 L\n<i></i>ll、L"));
    let lines = ["LL字 L", "ll、L"];
    let size = (480, 272);
    let track = grey_track(size, 2, Stream::default());
    let one = 1 << 30;
    let minus = NORMAL.wrapping_neg();
    let (w, h) = (480 << 16, 272 << 16);
    type Case = ([u32; 9], (f64, f64), fn(f64, f64) -> (f64, f64));
    let cases: [Case; 6] = [
        ([NORMAL, 0, 0, 0, NORMAL, 0, 0, 0, one], (480.0, 272.0), |x, y| (x, y)),
        ([0, NORMAL, 0, minus, 0, 0, h, 0, one], (272.0, 480.0), |x, y| (272.0 - y, x)),
        ([minus, 0, 0, 0, minus, 0, w, h, one], (480.0, 272.0), |x, y| (480.0 - x, 272.0 - y)),
        ([0, minus, 0, NORMAL, 0, 0, 0, w, one], (272.0, 480.0), |x, y| (y, 480.0 - x)),
        ([minus, 0, 0, 0, NORMAL, 0, w, 0, one], (480.0, 272.0), |x, y| (480.0 - x, y)),
        ([0, NORMAL, 0, NORMAL, 0, 0, 0, 0, one], (272.0, 480.0), |x, y| (y, x)),
    ];
    for (matrix, size, place) in cases {
        let mut file = progressive(&[track.clone()]);
        let header = inside(&file, b"tkhd") + 40;
        for (i, value) in matrix.into_iter().chain([w, h]).enumerate() {
            put(&mut file, header + 4 * i, value);
        }
        let input = TestFile::new(&file);
        let (report, output) = succeed(&input, &draw(&text, &font_file, &["--qp", "6"]));
        assert!(report.contains("\"name\":\"drawn_subtitles.visible\", \"expected\":\"1\", \"actual\":\"1\""), "{report}");
        let frames = decoded(&Movie::open(output.path()).unwrap(), 0);
        for (index, frame) in frames.iter().enumerate() {
            check_letters(frame, &Shown { size, place }, &lines, (grey(index) as f64, 235.0, 16.0));
        }
    }

    // Each sample is shown 4/3 times as wide as high.
    let color = ColorInfo { full_range: true, ..Default::default() };
    let wide = with_box(grey_track((360, 272), 1, Stream { color, sample_aspect: None }), b"pasp", &words(&[4, 3]));
    let mut file = progressive(&[wide]);
    let header = inside(&file, b"tkhd") + 76;
    put(&mut file, header, w);
    put(&mut file, header + 4, h);
    let input = TestFile::new(&file);
    let (_, output) = succeed(&input, &draw(&text, &font_file, &["--qp", "6"]));
    let shape = Shown { size: (480.0, 272.0), place: |x, y| (x * 4.0 / 3.0, y) };
    check_letters(&decoded(&Movie::open(output.path()).unwrap(), 0)[0], &shape, &lines, (grey(0) as f64, 255.0, 0.0));
    // The letters have the new size, and not the old one made larger.
    let (_, output) = succeed(&input, &draw(&text, &font_file, &["--qp", "6", "--size", "640x"]));
    let shape = Shown { size: (640.0, 362.0), place: |x, y| (x, y) };
    check_letters(&decoded(&Movie::open(output.path()).unwrap(), 0)[0], &shape, &lines, (grey(0) as f64, 255.0, 0.0));
}

/// How many squares a line of the text has, from the lowest line upwards.
fn squares(frame: &DecodedFrame) -> Vec<usize> {
    let (width, height) = (frame.width as usize, frame.height as usize);
    let size = 0.055 * height as f64;
    let count = |line: usize| {
        let y = 0.95 * height as f64 - (0.22 + 0.4 + 1.3 * line as f64) * size;
        let row = &frame.planes[0].data[y as usize * width..][..width];
        (1..width).filter(|&x| row[x] > 225 && row[x - 1] <= 225).count()
    };
    (0..3).map(count).take_while(|&count| count > 0).collect()
}

/// The movie pauses for half a second after five pictures. One text ends in the pause and
/// one begins in it, and each of them is seen for less than 2 ms beside it.
#[test]
fn a_text_stays_on_its_side_of_a_pause() {
    let mut track = grey_track((160, 90), 12, Stream::default());
    track.samples.iter_mut().for_each(|sample| sample.shift = 0);
    let picture = 1600; // in units of the movie
    track.edits = vec![(5 * picture, 0, NORMAL), (15 * picture, -1, NORMAL), (7 * picture, 5 * 512, NORMAL)];
    let input = TestFile::new(&progressive(&[track]));
    let file = text_file("1\n00:00:00,165 --> 00:00:00,400\n字\n\n2\n00:00:00,500 --> 00:00:00,668\n字字\n");
    let (_, output) = succeed(&input, &draw(&file, &TestFile::new(&font().file()), &[]));
    let movie = Movie::open(output.path()).unwrap();
    let parts: Vec<_> = shown(&movie, 0).iter().zip(decoded(&movie, 0)).map(|(part, frame)| ((part.1 * 1000.0).round(), squares(&frame))).collect();
    let with_text: Vec<_> = parts.into_iter().filter(|part| !part.1.is_empty()).collect();
    assert_eq!(with_text, [(133.0, vec![1]), (667.0, vec![2])]);
}

/// The texts appear and disappear with the nearest picture, whatever the movie shows
/// for how long, and pictures that last long are divided for them.
#[test]
fn texts_appear_when_the_file_says() {
    let font_file = TestFile::new(&font().file());
    let mut random = Random(11);
    let track = grey_track((160, 90), 12, Stream::default());
    let (mut divided, mut shorts) = (0, 0);
    for number in 0..8 {
        let mut track = track.clone();
        // From 20 ms to 40 ms, up to 700 ms, or both.
        for sample in &mut track.samples {
            let long = if number % 3 == 0 { 0 } else { random.one_of(&[0, 0, 10_000]) };
            sample.duration = 300 + random.below(300 + long) as u32;
            sample.shift = 0;
        }
        track.edits.clear();
        if number % 4 == 1 {
            let length = track.samples.iter().map(|sample| sample.duration as u64).sum::<u64>() * 3;
            let half = random.below(length / 2) + 1;
            track.edits = vec![
                (random.below(9000) as u32 + 1, -1, NORMAL),
                (half as u32, 0, NORMAL),
                (random.below(20_000) as u32 + 1, -1, NORMAL),
                ((length / 2) as u32, (length / 2 / 3) as i32 - 300, NORMAL),
            ];
        }
        let input = TestFile::new(&progressive(&[track]));
        let before = shown(&Movie::open(input.path()).unwrap(), 0);
        let end = before.last().unwrap().2;

        // One text after the other, with and without a time in between.
        let (mut texts, mut at) = (Vec::new(), random.below(100));
        while (at as f64) < 1000.0 * end - 40.0 && texts.len() < 8 {
            let long = random.one_of(&[90, 400, 1500]);
            let until = at + 10 + random.below(long);
            let is_seen = before.iter().any(|shown| shown.1 < until as f64 / 1000.0 && shown.2 > at as f64 / 1000.0);
            if is_seen {
                texts.push((at as f64 / 1000.0, until as f64 / 1000.0, 1 + texts.len() % 4));
                shorts += (until - at < 100) as usize;
            }
            at = until + random.one_of(&[0, 0, 30, 500]);
        }
        let time = |seconds: f64| format!("00:00:{:02}.{:03}", seconds as u32, (seconds * 1000.0).round() as u32 % 1000);
        let cues = texts.iter().map(|&(from, to, count)| format!("{} --> {}\n{}\n\n", time(from), time(to), "字".repeat(count)));
        let file = text_file(&format!("WEBVTT\n\n{}", cues.collect::<String>()));
        if texts.is_empty() {
            continue;
        }
        let (report, output) = succeed(&input, &draw(&file, &font_file, &[]));
        let movie = Movie::open(output.path()).unwrap();
        let (after, frames) = (shown(&movie, 0), decoded(&movie, 0));
        assert_eq!(after.len(), frames.len());
        divided += after.len() - before.len();

        // The same pictures at the same times, some of them in several parts.
        let mut parts = after.iter().zip(&frames).peekable();
        for &(sample, from, to) in &before {
            let mut at = from;
            while let Some((part, frame)) = parts.next_if(|part| (part.0.1 + part.0.2) / 2.0 < to) {
                assert!((part.1 - at).abs() < 1e-4, "{sample}: {part:?} instead of {at}");
                let top = &frame.planes[0].data[..160 * 20];
                let level = top.iter().map(|&s| s as f64).sum::<f64>() / top.len() as f64;
                assert!((level - grey(sample) as f64).abs() < 3.0, "{number}, {sample}: {level} in {part:?}, {before:?} became {after:?}");
                at = part.2;
            }
            assert!((at - to).abs() < 2e-4, "{sample}: up to {at} instead of {to}");
        }
        assert!(parts.next().is_none());

        for &(from, to, count) in &texts {
            let with: Vec<_> = after.iter().zip(&frames).filter(|(_, frame)| squares(frame).contains(&count)).map(|part| part.0).collect();
            // Another text of the same length can be far away.
            let is_mine = |part: &&&(usize, f64, f64)| part.1 < to && part.2 > from;
            assert!(with.iter().filter(is_mine).count() > 0, "{from} to {to} is not seen: {after:?}");
        }
        for (part, frame) in after.iter().zip(&frames) {
            let mut seen = squares(frame);
            seen.reverse();
            // What is shown for all of this time belongs to it, and nothing that is far away.
            let must: Vec<_> = texts.iter().filter(|text| text.0 + 0.0502 < part.1 && text.1 - 0.0502 > part.2).map(|text| text.2).collect();
            let may: Vec<_> = texts.iter().filter(|text| text.0 - 0.0502 < part.2 && text.1 + 0.0502 > part.1).map(|text| text.2).collect();
            assert!(must.iter().all(|count| seen.contains(count)), "{part:?}: {seen:?} without one of {must:?}");
            assert!(seen.iter().all(|count| may.contains(count)), "{part:?}: {seen:?} instead of {may:?}");
            // Nothing is shown for much longer than the file says.
            for text in texts.iter().filter(|text| seen.contains(&text.2) && text.0 < part.2 && text.1 > part.1) {
                let is_short = part.2 - part.1 <= 0.1001;
                assert!(is_short || part.1 > text.0 - 0.0502 && part.2 < text.1 + 0.0502, "{part:?} shows {text:?} of {texts:?}, {after:?}");
            }
        }
        assert!(report.contains(&format!("\"cues\":{},", texts.len())), "{report}");
    }
    assert!(divided >= 5 && shorts >= 5, "{divided}, {shorts}");
}

#[test]
fn a_picture_that_lasts_long_is_divided() {
    let mut track = grey_track((160, 90), 1, Stream::default());
    // Ten seconds.
    track.samples[0].duration = 153_600;
    track.samples[0].shift = 0;
    track.edits.clear();
    let input = TestFile::new(&progressive(&[track]));
    let file = text_file("1\n00:00:01,500 --> 00:00:03,000\n字\n\n2\n00:00:02,000 --> 00:00:03,000\n字字\n\n3\n00:00:09,980 --> 00:00:09,990\n字字字\n");
    let (report, output) = succeed(&input, &draw(&file, &TestFile::new(&font().file()), &[]));
    let movie = Movie::open(output.path()).unwrap();
    let parts: Vec<_> = shown(&movie, 0).iter().zip(decoded(&movie, 0)).map(|(part, frame)| ((part.2 * 1000.0).round(), squares(&frame))).collect();
    // No text is shown for less than 12 ms.
    let expected = [(1500.0, vec![]), (2000.0, vec![1]), (3000.0, vec![2, 1]), (9980.0, vec![]), (9992.0, vec![3]), (10000.0, vec![])];
    assert_eq!(parts, expected);
    let stated = "\"font\":\"Test\", \"fonts\":1, \"font_size\":5.0, \"most_lines\":2, \"pictures\":3, \"divided\":1, \"largest_shift_ms\":2.0";
    assert!(report.contains(stated), "{report}");
    assert!(report.contains("\"pictures\":6, \"key_frames\":3"), "{report}");
}

/// Slides in a track that counts whole seconds, or 25 units in one.
#[test]
fn a_coarse_clock_does_not_move_a_text() {
    for (timescale, duration) in [(1, 10), (25, 250)] {
        let mut track = grey_track((160, 90), 2, Stream::default());
        track.timescale = timescale;
        for sample in &mut track.samples {
            (sample.duration, sample.shift) = (duration, 0);
        }
        // The movie begins one second into the first picture, and pauses for two seconds
        // in front of the second one.
        track.edits = vec![(9 * 48_000, timescale as i32, NORMAL), (2 * 48_000, -1, NORMAL), (10 * 48_000, duration as i32, NORMAL)];
        let input = TestFile::new(&progressive(&[track]));
        // The second text begins 1 ms after the first one has ended.
        let file = text_file("1\n00:00:03,100 --> 00:00:03,400\n字\n\n2\n00:00:03,401 --> 00:00:03,431\n字字\n\n3\n00:00:12,000 --> 00:00:13,015\n字字字\n");
        let (report, output) = succeed(&input, &draw(&file, &TestFile::new(&font().file()), &[]));
        let movie = Movie::open(output.path()).unwrap();
        let parts: Vec<_> = shown(&movie, 0).iter().zip(decoded(&movie, 0)).map(|(part, frame)| ((part.1 * 1000.0).round(), squares(&frame))).collect();
        let expected = [(0.0, vec![]), (3100.0, vec![1]), (3400.0, vec![2]), (3431.0, vec![]), (11_000.0, vec![]), (12_000.0, vec![3]), (13_015.0, vec![])];
        assert_eq!(parts, expected, "{timescale}");
        assert!(report.contains("\"divided\":2, \"largest_shift_ms\":1.0"), "{report}");
    }
}

/// Encoding can be so coarse that the letters are gone. That is known when the first
/// picture with a text has been encoded.
#[test]
fn letters_that_encoding_destroys_are_an_error() {
    let input = TestFile::new(&progressive(&[grey_track((320, 180), 6, Stream::default())]));
    let font = TestFile::new(&font().file());
    let text = always("\u{200e}o");
    let (code, about) = ("target_unreachable", "the subtitle in line 2 cannot be read with --qp 51: the letters were ");
    fail(&input, &draw(&text, &font, &["--qp", "51"]), code, about);
    succeed(&input, &draw(&text, &font, &["--qp", "30"]));
}

/// Everything at once: the texts as a track and in the pictures, another size, and the
/// volume.
#[test]
fn drawing_works_together_with_all_other_changes() {
    let sound = aac_track(&tone(48_000, |_| -30.0), 0);
    let input = TestFile::new(&progressive(&[grey_track((160, 90), 30, Stream::default()), sound]));
    let file = text_file("1\n00:00:00,100 --> 00:00:00,400\n字\n\n2\n00:00:00,500 --> 00:00:10,000\nう<b>L</b>か\n");
    let mut two = TestFont { characters: vec![('A', 2)], ..font() };
    let first = font_file(&two.tables(), 20);
    two.characters = font().characters;
    let second = font_file(&two.tables(), 20 + first.len());
    let fonts = TestFile::new(&[&b"ttcf"[..], &words(&[1, 2, 20, 20 + first.len() as u32]), &first, &second].concat());
    let more = ["--font-number", "2", "--gain", "6", "--size", "320x", "--subtitles", file.path()];
    let (report, output) = succeed(&input, &draw(&file, &fonts, &more));
    assert!(report.contains("\"cues\":2, \"left_out\":0, \"shortened\":1, \"markup_removed\":0, \"font\":\"Test\", \"fonts\":2"), "{report}");
    let movie = Movie::open(output.path()).unwrap();
    assert_eq!((movie.tracks.len(), lines(&movie, 2).len()), (3, 2));
    let counts: Vec<usize> = decoded(&movie, 0).iter().map(|frame| squares(frame).first().copied().unwrap_or(0)).collect();
    // The last of the 30 pictures is hidden. The L has a part that is as high as the squares.
    assert_eq!(counts, [vec![0; 3], vec![1; 9], vec![0; 3], vec![3; 14]].concat());
    // The first font of the file has none of these characters.
    fail(&input, &draw(&file, &fonts, &[]), "missing_characters", "字 (U+5B57, line 2)");
}

#[test]
fn texts_that_cannot_be_drawn_are_refused_before_the_work() {
    let input = TestFile::new(&progressive(&[grey_track((160, 90), 6, Stream::default())]));
    let good = TestFile::new(&font().file());
    let refuse = |text: &TestFile, font: &TestFile, more: &[&str], code: &str, about: &str| fail(&input, &draw(text, font, more), code, about);
    refuse(&always("L"), &good, &["--font-number", "2"], "invalid_range", "the file has 1 font");
    refuse(&always("L"), &TestFile::new(b"no font"), &[], "unsupported_font", "");
    refuse(&always("L"), &TestFile::new(&good.read()[..600]), &[], "invalid_font", "");
    refuse(&always("L is"), &good, &[], "missing_characters", "i (U+0069, line 2), s (U+0073, line 2)");
    refuse(&always("ไทย"), &good, &[], "unsupported_script", "line 2");
    refuse(&always(&"字".repeat(400)), &good, &[], "text_too_long", "line 2 of the subtitle file");
    refuse(&text_file("1\nnothing\n"), &good, &[], "invalid_subtitles", "line");
    let late = "1\n00:00:00,000 --> 00:00:00,100\nL\n\n2\n00:00:00,200 --> 00:00:01,000\nL\n";
    refuse(&text_file(late), &good, &[], "range_out_of_bounds", "line 6 of the subtitle file: the subtitle is shown from 0.200 s to 1.000 s, but the movie ends at 0.200 s");
    let nowhere = ["--draw-subtitles", "/nowhere/at-all.srt", "--font", good.path()];
    fail(&input, &nowhere, "file_not_found", "");
    let sound = TestFile::new(&progressive(&[sound(4)]));
    fail(&sound, &draw(&always("L"), &good, &[]), "no_video_track", "");

    // A pause that is longer than the subtitle.
    let track = TestTrack { edits: vec![(4800, 1024, NORMAL), (48_000, -1, NORMAL), (4800, 1024 + 1536, NORMAL)], ..grey_track((160, 90), 6, Stream::default()) };
    let paused = TestFile::new(&progressive(&[track]));
    let during = text_file("1\n00:00:00,300 --> 00:00:00,900\nL\n");
    fail(&paused, &draw(&during, &good, &[]), "range_out_of_bounds", "but the movie shows no picture then");

    // Neither the font nor the texts are overwritten.
    let text = always("L");
    for output in [&text, &good] {
        let before = output.read();
        let result = run(&[&[input.path()][..], &draw(&text, &good, &["--overwrite", "--output", output.path()])].concat());
        let error = String::from_utf8(result.stderr).unwrap();
        assert!(result.status.code() == Some(1) && error.contains("output_is_input"), "{error}");
        assert_eq!(output.read(), before);
    }
}
