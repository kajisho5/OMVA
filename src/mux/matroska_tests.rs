//! What the verification of a written file notices, and which movies are refused.
//! tests/matroska/run_tests.py lets ffmpeg read written files.

use super::*;
use crate::chapters::Mark;
use crate::test_files::*;

fn movie(tracks: &[TestTrack]) -> Movie {
    Movie::read_input(Input::from(progressive(tracks))).unwrap()
}

fn file(movie: &Movie) -> R<File<'_>> {
    File::of(movie, Format::Matroska, false, Vec::new())
}

fn bytes(file: &File) -> (Vec<u8>, Vec<String>) {
    let mut bytes = Vec::new();
    let digests = file.emit(|more| {
        bytes.extend(more);
        Ok(())
    });
    (bytes, digests.unwrap())
}

/// The movie as it is read again, after it has passed the verification.
fn again(movie: &Movie) -> Movie {
    let file = file(movie).unwrap();
    let (bytes, digests) = bytes(&file);
    file.check(Input::from(bytes.clone()), &digests).unwrap();
    Movie::read_input(Input::from(bytes)).unwrap()
}

fn refusal(tracks: &[TestTrack]) -> (String, String) {
    file(&movie(tracks)).err().map_or(Default::default(), |error| (error.code, error.message))
}

/// Start and length of the parts of a track that are played, in units of `timescale`.
fn played(movie: &Movie, track: usize, timescale: u32) -> Vec<(i128, i128)> {
    let clock = movie.clock;
    let line = movie.timeline(track, clock);
    let mut all: Vec<(i128, i128)> = Vec::new();
    for shown in line.shown() {
        let (start, end) = (clock.units(shown.start, timescale), clock.units(shown.end, timescale));
        match all.last_mut() {
            Some(last) if last.1 == start => last.1 = end,
            _ => all.push((start, end)),
        }
    }
    all
}

/// Whatever single byte of a written file is wrong, the verification notices it.
#[test]
fn every_wrong_byte_is_found() {
    // The sound begins later, with a part that is not heard, and has a pause.
    let edits = vec![(4800, -1, NORMAL), (1024, 1024, NORMAL), (9600, -1, NORMAL), (2048, 2048, NORMAL)];
    let line = |text: &[u8]| [&[0, text.len() as u8], text].concat();
    let text = TestTrack { units: vec![line(b"First line"), line(b"Next line!")], ..subtitles(&[300, 200]) };
    let mut content = progressive(&[video(8), TestTrack { edits, ..sound(4) }, text]);
    let marks = [0, 1_000_000].map(|start| Mark { start, title: b"part" });
    insert(&mut content, &[b"moov"], &boxed(b"udta", &boxed(b"chpl", &chapters::written(&marks).unwrap())));
    let movie = Movie::read_input(Input::from(content)).unwrap();
    let file = file(&movie).unwrap();
    let (good, digests) = bytes(&file);
    assert_eq!(file.size, good.len() as u64);
    file.check(Input::from(good.clone()), &digests).unwrap();
    let mut missed = Vec::new();
    for at in 0..good.len() {
        for change in [0x01, 0x80, 0xFF] {
            let mut bad = good.clone();
            bad[at] ^= change;
            if file.check(Input::from(bad), &digests).is_ok() {
                let near: Vec<String> = good[at.saturating_sub(12)..at].iter().map(|byte| format!("{byte:02x}")).collect();
                missed.push(format!("{at} ^{change:02x} behind {}", near.join(" ")));
            }
        }
    }
    assert!(missed.is_empty(), "{} missed:\n{}", missed.len(), missed.join("\n"));
    for cut in [1, 100, good.len() / 2] {
        assert!(file.check(Input::from(good[..good.len() - cut].to_vec()), &digests).is_err());
    }
}

#[test]
fn sound_keeps_its_start_its_pauses_and_its_end() {
    for edits in [
        // All of it, and without the first frame.
        vec![(4096, 0, NORMAL)],
        vec![(3072, 1024, NORMAL)],
        // Begins later, in the middle of a frame, and ends in one.
        vec![(4800, -1, NORMAL), (2000, 1500, NORMAL)],
        // A pause that is shorter than half a frame, and a longer one.
        vec![(2048, 0, NORMAL), (240, -1, NORMAL), (2048, 2048, NORMAL)],
        vec![(1000, 0, NORMAL), (48000, -1, NORMAL), (2048, 2048, NORMAL)],
        // Goes on in the middle of a frame.
        vec![(1000, 0, NORMAL), (4800, -1, NORMAL), (1500, 2548, NORMAL)],
        // A frame between that is not heard.
        vec![(1024, 0, NORMAL), (480, -1, NORMAL), (2048, 2048, NORMAL)],
    ] {
        let movie = movie(&[TestTrack { edits: edits.clone(), ..sound(4) }]);
        let (before, after) = (played(&movie, 0, 48000), played(&again(&movie), 0, 48000));
        assert_eq!(before.len(), after.len(), "{edits:?}: {before:?} {after:?}");
        for (a, b) in before.iter().zip(&after) {
            // A tick has 48 units.
            assert!((a.0 - b.0).abs() <= 49 && (a.1 - b.1).abs() <= 49, "{edits:?}: {before:?} {after:?}");
        }
    }
}

#[test]
fn what_players_would_show_differently_is_refused() {
    let edits = |edits: &[(u32, i32, u32)]| TestTrack { edits: edits.to_vec(), ..video(8) };
    for (track, reason) in [
        (edits(&[(8000, 1536, NORMAL)]), "not shown"),
        (edits(&[(4800, 1024, NORMAL)]), "not shown"),
        (edits(&[(1600, 1024, NORMAL), (4800, -1, NORMAL), (11200, 1536, NORMAL)]), "nothing for a while"),
        (TestTrack { edits: vec![(1024, 0, NORMAL), (100, 2148, NORMAL)], ..sound(4) }, "only the middle"),
        (TestTrack { edits: vec![(1024, 9000, NORMAL)], ..sound(4) }, "plays nothing"),
        (edits(&[(1024, 90000, NORMAL)]), "plays nothing"),
        // All that is played lies behind the sound of the only frame.
        (TestTrack { edits: vec![(1024, 1024, NORMAL)], samples: vec![Stated { duration: 90000, ..frames(1)[0] }], ..sound(0) }, "plays nothing"),
    ] {
        let (code, message) = refusal(&[track]);
        assert_eq!(code, "unsupported_edit_list", "{reason}: {message}");
        assert!(message.contains(reason), "{message}");
    }
}

#[test]
fn a_second_pass_changes_nothing() {
    let late = TestTrack { edits: vec![(4800, -1, NORMAL), (2048, 1024, NORMAL)], more: roll(4, 1), ..sound(4) };
    let mut movie = movie(&[video(8), late]);
    let mut passes = Vec::new();
    for _ in 0..3 {
        passes.push(bytes(&file(&movie).unwrap()).0);
        movie = again(&movie);
    }
    assert!(passes[1] == passes[2], "the second and the third file differ");
}

/// Whether a movie and its copy play the same at the same time, in samples.
fn compare_times(movie: &Movie, near: i128) {
    let (before, after) = (played(movie, 0, 48000), played(&again(movie), 0, 48000));
    let ends = |all: &[(i128, i128)]| (all[0].0, all[all.len() - 1].1);
    let ((a, b), (c, d)) = (ends(&before), ends(&after));
    assert!((a - c).abs() <= near && (b - d).abs() <= near, "{a} to {b}, and {c} to {d}");
    // How much is heard until a time differs as little.
    for at in (0..b).step_by(4800) {
        let heard = |all: &[(i128, i128)]| all.iter().map(|part| (at.min(part.1) - part.0).max(0)).sum::<i128>();
        assert!((heard(&before) - heard(&after)).abs() <= near + 48 * before.len() as i128, "at {at}");
    }
}

/// Each pause is too short for the format, but all of them together are not.
#[test]
fn short_pauses_do_not_add_up() {
    let edits: Vec<_> = (0..40).flat_map(|part| [(480, 480 * part, NORMAL), (72, -1, NORMAL)]).collect();
    let entry = {
        let mut fields = vec![0; 28];
        (fields[7], fields[17], fields[19]) = (1, 1, 16);
        fields[24..26].copy_from_slice(&48000u16.to_be_bytes());
        boxed(b"sowt", &fields)
    };
    let samples = vec![Stated { size: 2, duration: 1, shift: 0, sync: true }; 480 * 40];
    compare_times(&movie(&[TestTrack { entries: vec![entry], samples, edits, ..sound(0) }]), 3 * 48);

    let edits: Vec<_> = (0..40).flat_map(|part| [(1024, 1024 * part, NORMAL), (72, -1, NORMAL)]).collect();
    compare_times(&movie(&[TestTrack { edits, ..sound(40) }]), 3 * 48);
}

/// Recorders state the length of a frame by a clock that is not that of the sound.
#[test]
fn frames_keep_the_times_that_a_movie_states() {
    for durations in [&[1024, 1022, 1026][..], &[1026], &[1022], &[1024, 1024, 1030], &[1024, 5000], &[1000, 1024, 1049]] {
        let samples = frames(600).into_iter().zip(durations.iter().cycle()).map(|(frame, &duration)| Stated { duration, ..frame });
        let movie = movie(&[TestTrack { samples: samples.collect(), ..sound(0) }]);
        let starts = |movie: &Movie| movie.timeline(0, movie.clock).shown().map(|shown| movie.clock.units(shown.start, 48000)).collect::<Vec<i128>>();
        let (before, after) = (starts(&movie), starts(&again(&movie)));
        let farthest = before.iter().zip(&after).map(|(a, b)| (a - b).abs()).max();
        assert!(before.len() == after.len() && farthest <= Some(3 * 48), "{durations:?}: {farthest:?}");
    }
}

fn with_boxes(more: &[Vec<u8>]) -> Movie {
    let entry = avc1(&SPS, &PPS);
    movie(&[TestTrack { entries: vec![boxed(b"avc1", &[&entry[8..], &more.concat()].concat())], ..video(4) }])
}

#[test]
fn every_look_of_the_pictures_can_be_written() {
    let numbers = |kind: &[u8; 4], numbers: [u8; 3], more: &[u8]| {
        boxed(b"colr", &[&kind[..], &numbers.map(|number| [0, number]).concat(), more].concat())
    };
    let clap = |fields: [i32; 8]| boxed(b"clap", &fields.map(i32::to_be_bytes).concat());
    for (name, more) in [
        ("colours of QuickTime, which have no range", numbers(b"nclc", [1, 1, 1], &[])),
        ("unknown colours", numbers(b"nclx", [2, 2, 2], &[0])),
        ("unknown colours with the full range", numbers(b"nclx", [2, 2, 2], &[0x80])),
        ("an unknown brightness", boxed(b"clli", &[0; 4])),
        ("fields in an unknown order", boxed(b"fiel", &[2, 0])),
        ("a part of the pictures", clap([300, 1, 180, 1, 0, 1, 0, 1])),
        ("a part that is no number", clap([i32::MAX, i32::MAX, i32::MAX, 1, i32::MIN, i32::MAX, i32::MIN, 1])),
    ] {
        let movie = with_boxes(&[more]);
        let passes = file(&movie).and_then(|file| {
            let (bytes, digests) = bytes(&file);
            file.check(Input::from(bytes), &digests).map(|_| ())
        });
        assert!(passes.is_ok(), "{name}: {:?}", passes.map_err(|error| error.message));
    }
}

#[test]
fn a_subtitle_keeps_its_lines_and_its_style() {
    let sample = |text: &str, styles: &[(u16, u16, u8)]| {
        let records: Vec<u8> = styles.iter().flat_map(|(from, to, face)| [&from.to_be_bytes()[..], &to.to_be_bytes(), &[0, 1, *face, 18, 255, 255, 255, 255]].concat()).collect();
        let styl = boxed(b"styl", &[&(styles.len() as u16).to_be_bytes()[..], &records].concat());
        [&(text.len() as u16).to_be_bytes()[..], text.as_bytes(), if styles.is_empty() { &[] } else { &styl }].concat()
    };
    let entry = |face: u8, color: u8| {
        let mut fields = vec![0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0xFF];
        fields.extend([0; 12]);
        fields.extend([0, 0, 0, 0, 0, 1, face, 18, 255, 255, color, 255]);
        boxed(b"tx3g", &fields)
    };
    let units = vec![
        sample("One\n\n \nTwo\n", &[(0, 9, BOLD)]),
        sample("plain and not", &[(0, 5, 0)]),
        sample("\n\n", &[]),
        sample("default", &[]),
    ];
    for (face, color, has_more) in [(0, 255, false), (ITALIC, 255, false), (0, 0, true)] {
        let track = TestTrack {
            entries: vec![entry(face, color)],
            samples: units.iter().map(|unit| Stated { size: unit.len() as u32, duration: 300, shift: 0, sync: true }).collect(),
            units: units.clone(),
            ..subtitles(&[])
        };
        let movie = movie(&[track]);
        let output = again(&movie);
        let found: Vec<(String, Vec<subtitles::Style>)> = (0..output.tracks[0].samples.count())
            .filter_map(|sample| subtitle(&output, 0, sample).unwrap())
            .filter(|text| !text.shown.text.is_empty())
            .map(|text| (text.shown.text, text.shown.styles))
            .collect();
        let style = |range: std::ops::Range<usize>, face: u8| if face == 0 { Vec::new() } else { vec![(range, face)] };
        let first = if face == 0 { vec![(0..6, BOLD)] } else { vec![(0..6, BOLD), (6..7, face)] };
        let expected = [("One\nTwo", first), ("plain and not", style(5..13, face)), ("default", style(0..7, face))];
        assert_eq!(found, expected.map(|(text, styles)| (text.to_string(), styles)), "{face} {color}");
        let left_out = file(&movie).unwrap().not_carried_over;
        assert_eq!(left_out.iter().any(|path| path.contains("colours")), has_more, "{left_out:?}");
    }
}

/// Whatever a movie states about its sound, the file plays the same or is refused.
#[test]
fn sound_is_right_or_refused() {
    let mut random = Random(77);
    let (mut written, mut refused) = (0, 0);
    for round in 0..3000 {
        let count = 2 + random.below(30) as usize;
        let usual = random.one_of(&[1024, 1024, 1024, 1023, 1026, 1400, 3000]);
        let is_uneven = random.below(2) == 0;
        let samples: Vec<Stated> = frames(count)
            .into_iter()
            .map(|frame| Stated { duration: if is_uneven { random.one_of(&[usual, usual, 1000, 1049, 1100, 5]) } else { usual }, ..frame })
            .collect();
        let total: u32 = samples.iter().map(|sample| sample.duration).sum();
        let (mut edits, mut at) = (Vec::new(), 0);
        for _ in 0..random.below(6) {
            if random.below(3) > 0 {
                edits.push((random.one_of(&[1, 30, 72, 96, 110, 240, 500, 513, 900, 48000]), -1, NORMAL));
            }
            at += random.one_of(&[0, 0, 1, 100, 1024, 1500]);
            let length = random.one_of(&[1, 500, 1000, 1024, 2048, 3000, 10000]).min(total.saturating_sub(at));
            if length > 0 {
                edits.push((length, at as i32, NORMAL));
                at += length;
            }
        }
        if edits.last().is_some_and(|edit| edit.1 < 0) {
            edits.pop();
        }
        let movie = movie(&[TestTrack { samples, edits: edits.clone(), ..sound(0) }]);
        match file(&movie) {
            Ok(file) => {
                let (bytes, digests) = bytes(&file);
                let checked = file.check(Input::from(bytes), &digests).map(|_| ()).map_err(|error| (error.message, error.details));
                assert!(checked.is_ok(), "round {round}: {edits:?}, frames of {usual}, uneven {is_uneven}: {checked:?}");
                written += 1;
            }
            Err(error) => {
                assert!(error.code == "unsupported_edit_list", "round {round}: {}", error.message);
                refused += 1;
            }
        }
    }
    assert!(written > 1000 && refused > 100, "{written} written, {refused} refused");
}
