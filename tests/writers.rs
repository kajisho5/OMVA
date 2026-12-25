//! Runs remux, cut, extract and join on small files that are built box by box,
//! and reads their outputs back. No other program is needed.

use omva::chapters::{self, Mark};
use omva::movie::Movie;
use std::process::{Command, Output};

// Not every test program needs all of it.
#[allow(dead_code)]
#[path = "../src/test_files.rs"]
mod test_files;
use test_files::*;

fn run(program: &str, arguments: &[&str]) -> Output {
    let path = match program {
        "remux" => env!("CARGO_BIN_EXE_remux"),
        "cut" => env!("CARGO_BIN_EXE_cut"),
        "extract" => env!("CARGO_BIN_EXE_extract"),
        _ => env!("CARGO_BIN_EXE_join"),
    };
    Command::new(path).args(arguments).env_remove("OMVA_USAGE_LOG").output().unwrap()
}

/// Run a component that has to succeed. Returns its report and its output.
fn succeed(program: &str, arguments: &[&str]) -> (String, Movie) {
    let output = TestFile::new(&[]);
    let result = run(program, &[arguments, &["--overwrite", "--output", output.path()]].concat());
    let error = String::from_utf8_lossy(&result.stderr);
    assert!(result.status.success(), "{program}: {error}");
    let report = String::from_utf8(result.stdout).unwrap().replace(": ", ":");
    assert!(report.contains("\"verified\":true"), "{report}");
    (report, Movie::open(output.path()).unwrap())
}

/// Run a component that has to fail. Returns the error. The file in its way
/// stays as it is.
fn fail(program: &str, arguments: &[&str]) -> String {
    let output = TestFile::new(b"mine");
    let result = run(program, &[arguments, &["--overwrite", "--output", output.path()]].concat());
    assert_eq!((result.status.code(), output.read()), (Some(1), b"mine".to_vec()));
    assert!(result.stdout.is_empty());
    String::from_utf8(result.stderr).unwrap()
}

/// The bytes of all samples of a track, and when the movie plays each of
/// them, in units of 1 / 48000 s.
fn played(movie: &Movie, track: usize) -> Vec<(Vec<u8>, i128, i128)> {
    let samples: Vec<_> = movie.tracks[track].samples.iter().collect();
    let clock = movie.clock;
    let line = movie.timeline(track, clock);
    let read = |s: omva::movie::Shown| {
        let sample = samples[s.sample];
        let mut bytes = vec![0; sample.size as usize];
        movie.read(sample.offset, &mut bytes).unwrap();
        (bytes, clock.units(s.start, 48000), clock.units(s.end, 48000))
    };
    line.shown().map(read).collect()
}

/// Video and sound in fragments of one group of pictures.
fn fragments() -> Vec<u8> {
    let (v, s) = (video(8), sound(12));
    let mut file = initialization(&[v.clone(), s.clone()], &[[1, 512, 0, 0], [1, 1024, 0, 0]]);
    for part in 0..2 {
        let (pictures, frames) = (part * 4..part * 4 + 4, part * 6..part * 6 + 6);
        let first: Vec<u8> = pictures.clone().flat_map(|i| v.payload(i)).collect();
        let second: Vec<u8> = frames.clone().flat_map(|i| s.payload(i)).collect();
        let row = |i: usize| {
            let Stated { size, sync, shift, .. } = v.samples[i];
            words(&[size, if sync { 0 } else { 0x1_0000 }, shift as u32])
        };
        let rows: Vec<u8> = pictures.clone().flat_map(row).collect();
        let sizes: Vec<u8> = frames.clone().flat_map(|i| words(&[s.samples[i].size])).collect();
        file.extend(moof(|size| {
            let traf = |id: u32, time: usize, offset: u32, count: usize, fields: u32, rows: &[u8]| {
                let head = full(b"tfhd", 0, 0x2_0000, &words(&[id]));
                let time = full(b"tfdt", 0, 0, &words(&[time as u32]));
                let run = full(b"trun", 0, 1 | fields, &[&words(&[count as u32, offset])[..], rows].concat());
                boxed(b"traf", &[head, time, run].concat())
            };
            let behind = size + 8 + first.len() as u32;
            vec![traf(1, part * 2048, size + 8, 4, 0xE00, &rows), traf(2, part * 6144, behind, 6, 0x200, &sizes)]
        }));
        file.extend(boxed(b"mdat", &[&first[..], &second].concat()));
    }
    file
}

#[test]
fn a_fragmented_file_keeps_its_samples() {
    let (input, progressive) = (TestFile::new(&fragments()), TestFile::new(&progressive(&[video(8), sound(12)])));
    let expected = Movie::open(progressive.path()).unwrap();
    for (program, arguments) in [("remux", &[][..]), ("cut", &["--start", "0"])] {
        let (_, output) = succeed(program, &[&[input.path()], arguments].concat());
        for track in 0..2 {
            assert_eq!(played(&output, track), played(&expected, track), "{program}");
        }
    }
    let (_, output) = succeed("extract", &[input.path()]);
    assert_eq!(played(&output, 0), played(&expected, 1));
    let (_, output) = succeed("join", &[input.path(), progressive.path()]);
    assert_eq!((output.tracks[0].samples.count(), output.tracks[1].samples.count()), (16, 24));
}

/// The sound begins 0.1 s after the pictures.
fn late() -> TestTrack {
    TestTrack { edits: vec![(4800, -1, NORMAL), (12 * 1024, 0, NORMAL)], ..sound(12) }
}

#[test]
fn cut_keeps_the_delay_of_the_sound() {
    let input = TestFile::new(&progressive(&[video(12), late()]));
    let (_, output) = succeed("cut", &[input.path(), "--start", "0"]);
    assert_eq!(played(&output, 1)[0].1, 4800);
    // From the picture 4 at 6400 on, the sound is there from the start.
    let (report, output) = succeed("cut", &[input.path(), "--start", "0.15"]);
    assert!(report.contains("\"actual_start\":0.133333"), "{report}");
    let sound = played(&output, 1);
    assert_eq!((sound[0].0.clone(), sound[0].1, sound[0].2), (late().payload(1), 0, 448));
}

#[test]
fn cut_keeps_every_picture_that_appears_before_the_end() {
    let input = TestFile::new(&progressive(&[video(12), sound(20)]));
    // Pictures are shown for 1600 units. They are decoded as 0 1 2 3 and
    // shown as 0 2 1 3.
    let order = [0, 2, 1, 3, 4, 6, 5, 7, 8, 10, 9, 11];
    for (end, count) in [("0.02", 1), ("0.05", 2), ("0.09", 3), ("0.12", 4), ("0.16", 5), ("0.2", 6), ("0.39", 12)] {
        let (_, output) = succeed("cut", &[input.path(), "--start", "0", "--end", end]);
        let shown: Vec<_> = played(&output, 0).into_iter().map(|p| (p.0, p.1)).collect();
        let expected = |(i, &picture): (usize, &usize)| (video(12).payload(picture), i as i128 * 1600);
        assert_eq!(shown, order[..count].iter().enumerate().map(expected).collect::<Vec<_>>(), "end {end}");
    }
}

/// A part begins with the picture that is on the screen at the requested time,
/// wherever the sync pictures are. What only the decoder needs is in front of
/// it, but not played.
#[test]
fn cut_begins_with_the_picture_on_the_screen() {
    let input = TestFile::new(&progressive(&[video(12), late()]));
    let whole = Movie::open(input.path()).unwrap();
    let behind = |track: usize, time: i128| {
        let rest = played(&whole, track).into_iter().filter(|s| s.2 > time);
        rest.map(|(bytes, start, end)| (bytes, (start - time).max(0), end - time)).collect::<Vec<_>>()
    };
    // Every fourth picture is a sync picture, and each is shown for 1600 units.
    for (number, picture) in played(&whole, 0).iter().enumerate() {
        let (start, lead) = (picture.1, number as i128 / 4 * 6400);
        for time in [start, start + 1, start + 1599] {
            let time = format!("{:.9}", time as f64 / 48000.0);
            let (report, output) = succeed("cut", &[input.path(), "--start", &time]);
            assert!(report.contains(&format!("\"actual_start\":{:.6}", start as f64 / 48000.0)), "{time}: {report}");
            assert_eq!(played(&output, 0), behind(0, start), "{time}");
            assert_eq!(played(&output, 1), behind(1, start), "{time}");
            // Without the edit lists, both tracks begin at the sync picture.
            let first = |track: usize| {
                let sample = output.tracks[track].samples.iter().next()?;
                let mut bytes = vec![0; sample.size as usize];
                output.read(sample.offset, &mut bytes).unwrap();
                Some(bytes)
            };
            assert_eq!(first(0), Some(video(12).payload(number / 4 * 4)), "{time}");
            // The sound has one frame more, which its decoder needs. A track
            // that plays nothing in the range stays without samples.
            let frame = ((lead - 4800).max(0) / 1024 - 1).max(0) as usize;
            let is_over = behind(1, start).is_empty();
            assert_eq!(first(1), (!is_over).then(|| late().payload(frame)), "{time}");

            let (report, output) = succeed("cut", &[input.path(), "--start", &time, "--lead-in", "show"]);
            assert!(report.contains(&format!("\"actual_start\":{:.6}", lead as f64 / 48000.0)), "{time}: {report}");
            assert_eq!((played(&output, 0), played(&output, 1)), (behind(0, lead), behind(1, lead)), "{time}");
        }
    }
}

/// A movie that leaves out pictures plays the rest as a piece of its own. The
/// lead-in never reaches back into the piece in front.
#[test]
fn the_lead_in_stays_within_its_piece() {
    // The pictures 0 to 3 and 6 to 11. Every fourth is a sync picture.
    let edits = vec![(4 * 1600, 1024, NORMAL), (6 * 1600, 1024 + 6 * 512, NORMAL)];
    let input = TestFile::new(&progressive(&[TestTrack { edits, ..video(12) }]));
    for (lead_in, start, first) in [("hide", "0.166667", 7), ("show", "0.133333", 6)] {
        let (report, output) = succeed("cut", &[input.path(), "--start", "0.17", "--lead-in", lead_in]);
        assert!(report.contains(&format!("\"actual_start\":{start}")), "{report}");
        let shown: Vec<_> = played(&output, 0).into_iter().map(|(bytes, ..)| bytes).collect();
        let whole = Movie::open(input.path()).unwrap();
        let expected: Vec<_> = played(&whole, 0).into_iter().map(|(bytes, ..)| bytes).skip(first - 2).collect();
        assert_eq!(shown, expected, "{lead_in}");
    }
}

/// In an open group, pictures that are decoded behind the sync picture appear in
/// front of it, and need the pictures of the group before. A movie can begin
/// with one of them. Every cut in such a place writes a movie like that.
#[test]
fn cut_copies_the_group_that_the_first_picture_needs() {
    let mut open = video(12);
    // When the pictures appear, in decoding order. 4 and 8 are sync pictures.
    let order = [0, 2, 1, 3, 6, 4, 5, 7, 10, 8, 9, 11];
    for (index, place) in order.into_iter().enumerate() {
        open.samples[index].shift = (place - index as i32) * 512 + 1024;
    }
    for (first, copied, hidden) in [(4, 0, "0.133333"), (5, 0, "0.166667"), (6, 4, "0.066667"), (7, 4, "0.100000")] {
        let edits = vec![(1600 * (12 - first), 1024 + first as i32 * 512, NORMAL)];
        let input = TestFile::new(&progressive(&[TestTrack { edits, ..open.clone() }]));
        let (report, output) = succeed("cut", &[input.path(), "--start", "0"]);
        assert_eq!(played(&output, 0), played(&Movie::open(input.path()).unwrap(), 0), "{first}");
        assert_eq!(output.tracks[0].samples.count(), 12 - copied, "{first}");
        assert!(report.replace(' ', "").contains(&format!("\"hidden_before\":{hidden}")), "{first}: {report}");
    }
}

/// What `movie` plays from `start` to `end`, in units of 1 / 48000 s.
fn clipped(movie: &Movie, track: usize, start: i128, end: i128) -> Vec<(Vec<u8>, i128, i128)> {
    let all = played(movie, track).into_iter().filter(|s| s.1 < end && s.2 > start);
    all.map(|(bytes, from, to)| (bytes, from.max(start) - start, to.min(end) - start)).collect()
}

/// Not every player follows an edit list that begins within a subtitle. So the
/// samples themselves state for how long each is shown, and nothing that was
/// cut away stays in the file.
#[test]
fn a_subtitle_is_shown_for_the_part_of_its_time_that_is_left() {
    let input = TestFile::new(&progressive(&[video(30), subtitles(&[250, 300, 100, 350])]));
    let movie = Movie::open(input.path()).unwrap();
    for (start, end, first, durations) in [
        // The picture 8 appears at 0.2667 s. It is not a multiple of 1 ms.
        ("0.27", "0.6", 1, vec![283, 50]),
        ("0.4", "0.5", 1, vec![100]),
        // The end is that of the picture 7, at 0.2667 s.
        ("0", "0.25", 0, vec![250, 17]),
        ("0.7", "1", 3, vec![300]),
        // The pictures are copied from 0.5333 s on. The subtitle 1 ends at 0.55 s.
        ("0.6", "1", 2, vec![50, 350]),
        ("0", "1", 0, vec![250, 300, 100, 350]),
    ] {
        let (report, output) = succeed("cut", &[input.path(), "--start", start, "--end", end]);
        let track = &output.tracks[1];
        let stated: Vec<u32> = track.samples.durations().from(0).collect();
        let off = stated.iter().zip(&durations).map(|(a, b)| a.abs_diff(*b)).max();
        assert_eq!((stated.len(), off <= Some(1)), (durations.len(), true), "{start}: {stated:?}");
        // It can end within a unit of its clock, but it begins at a subtitle.
        assert!(track.edits.iter().flatten().all(|e| e.media_time == 0), "{start}: {:?}", track.edits);
        assert_eq!(track.handler, *b"sbtl");
        let bytes: Vec<_> = played(&output, 1).into_iter().map(|s| s.0).collect();
        assert_eq!(bytes, played(&movie, 1)[first..first + durations.len()].iter().map(|s| s.0.clone()).collect::<Vec<_>>());
        // A subtitle that is shown in part hides nothing. The pictures do.
        assert!(start != "0" || report.contains("\"hidden_before\":0.000000"), "{report}");
    }
    // In a join each input is shown for as long as its pictures are.
    let long = TestFile::new(&progressive(&[video(30), subtitles(&[250, 300, 100, 750])]));
    let (_, output) = succeed("join", &[input.path(), long.path(), input.path()]);
    let mut expected = clipped(&movie, 1, 0, 48000);
    let second = Movie::open(long.path()).unwrap();
    expected.extend(played(&second, 1).into_iter().map(|(bytes, a, b)| (bytes, a + 48000, b + 48000)));
    expected.extend(clipped(&movie, 1, 0, 48000).into_iter().map(|(bytes, a, b)| (bytes, a + 115200, b + 115200)));
    assert_eq!(played(&output, 1), expected);
    assert!(output.tracks[1].edits.is_none());
    // A subtitle that the input hides completely stays as it is.
    let hidden = TestTrack { edits: vec![(24000, 400, NORMAL)], ..subtitles(&[250, 300, 100, 350]) };
    let hidden = TestFile::new(&progressive(&[video(15), hidden]));
    let (_, output) = succeed("join", &[hidden.path(), hidden.path()]);
    let stated: Vec<u32> = output.tracks[1].samples.durations().from(0).collect();
    assert_eq!(stated, [250, 300, 100, 250, 250, 300, 100, 250]);
}

/// The clock of the subtitles is so coarse that a picture is shown for less
/// than half a unit of it. The subtitle does not lose its duration.
#[test]
fn a_subtitle_is_longer_than_nothing() {
    let long = TestTrack { timescale: 10, ..subtitles(&[10]) };
    let input = TestFile::new(&progressive(&[video(30), long]));
    // The third picture is shown from 0.0667 to 0.1 s.
    let (_, output) = succeed("cut", &[input.path(), "--start", "0.07", "--end", "0.1"]);
    assert_eq!(played(&output, 1).iter().map(|s| (s.1, s.2)).collect::<Vec<_>>(), [(0, 1600)]);
    let stated: Vec<u32> = output.tracks[1].samples.durations().from(0).collect();
    assert_eq!(stated, [9]);
}

/// A movie of 60 pictures, 2 seconds, with chapters that begin at these times
/// in milliseconds.
fn with_chapters(marks: &[(u64, &str)]) -> Vec<u8> {
    let marks: Vec<Mark> = marks.iter().map(|m| Mark { start: m.0 * 10_000, title: m.1.as_bytes() }).collect();
    let mut file = progressive(&[video(60)]);
    insert(&mut file, &[b"moov"], &boxed(b"udta", &boxed(b"chpl", &chapters::written(&marks).unwrap())));
    file
}

/// The chapters of a movie, with their times in milliseconds.
fn chapters_of(movie: &Movie) -> Vec<(u64, String)> {
    let marks = chapters::read(&movie.moov[inside(&movie.moov, b"chpl")..]).unwrap();
    marks.iter().map(|m| (m.start / 10_000, String::from_utf8(m.title.to_vec()).unwrap())).collect()
}

#[test]
fn chapters_begin_where_their_pictures_are() {
    let text = |list: &[(u64, &str)]| list.iter().map(|m| (m.0, m.1.to_string())).collect::<Vec<_>>();
    let first = TestFile::new(&with_chapters(&[(0, "a"), (500, "b"), (500, "c"), (1500, "終わり")]));
    // The picture on the screen at 0.61 s appears at 0.6 s.
    for (start, end, expected) in [
        ("0", "2", &[(0, "a"), (500, "c"), (1500, "終わり")][..]),
        ("0.61", "1.6", &[(0, "c"), (900, "終わり")]),
        ("0.61", "1.5", &[(0, "c")]),
        ("1.5", "2", &[(0, "終わり")]),
    ] {
        let (report, output) = succeed("cut", &[first.path(), "--start", start, "--end", end]);
        assert_eq!(chapters_of(&output), text(expected), "{start} to {end}");
        assert!(report.contains("chapter_marks") && !report.contains("chpl"), "{report}");
    }

    // What is in front of the first chapter of an input belongs to the last
    // one of the input in front of it.
    let second = TestFile::new(&with_chapters(&[(100, "d"), (2000, "behind the end")]));
    let (report, output) = succeed("join", &[first.path(), second.path(), first.path()]);
    let all = [(0, "a"), (500, "c"), (1500, "終わり"), (2100, "d"), (4000, "a"), (4500, "c"), (5500, "終わり")];
    assert_eq!(chapters_of(&output), text(&all));
    assert!(!report.contains("chpl"), "{report}");
}

#[test]
fn chapters_that_cannot_be_moved_are_named() {
    let named = |report: &str, path: &str| report.contains(&format!("\"{path}\""));
    let good = TestFile::new(&with_chapters(&[(0, "a")]));
    let without = TestFile::new(&progressive(&[video(60)]));
    let many: Vec<(u64, &str)> = (0..200).map(|i| (i, "a")).collect();
    let many = TestFile::new(&with_chapters(&many));
    let mut other = with_chapters(&[(0, "a")]);
    let at = inside(&other, b"chpl");
    other[at] = 0;
    let other = TestFile::new(&other);
    let unsorted = TestFile::new(&with_chapters(&[(900, "a"), (100, "b")]));
    for file in [&other, &unsorted] {
        let (report, output) = succeed("cut", &[file.path(), "--start", "0.5"]);
        assert!(named(&report, "moov/udta/chpl"), "{report}");
        assert!(!output.moov.windows(4).any(|w| w == b"chpl"));
        let (report, output) = succeed("remux", &[file.path()]);
        assert!(!report.contains("chpl") && output.moov.windows(4).any(|w| w == b"chpl"), "{report}");
    }
    // Only the first box counts. What another one is there for is unknown.
    let mut twice = with_chapters(&[(0, "a"), (1000, "b")]);
    insert(&mut twice, &[b"moov", b"trak"], &boxed(b"udta", &boxed(b"chpl", &[1, 0, 0, 0, 0, 0, 0, 0, 0])));
    let twice = TestFile::new(&twice);
    let (report, output) = succeed("cut", &[twice.path(), "--start", "1"]);
    assert!(named(&report, "moov/trak[0]/udta/chpl") && !named(&report, "moov/udta/chpl"), "{report}");
    assert_eq!(chapters_of(&output), [(0, "b".to_string())]);
    // There is no place for the chapters if the first input has none.
    let (report, _) = succeed("join", &[without.path(), good.path()]);
    assert!(named(&report, "input[1]/moov/udta/chpl"), "{report}");
    let (_, output) = succeed("join", &[good.path(), without.path()]);
    assert_eq!(chapters_of(&output), [(0, "a".to_string())]);
    // The box can state 255 of them.
    let (report, _) = succeed("join", &[many.path(), many.path()]);
    assert!(named(&report, "input[0]/moov/udta/chpl") && named(&report, "input[1]/moov/udta/chpl"), "{report}");
}

/// The times of a movie need not be multiples of 100 ns. A chapter that begins
/// where one of the inputs of a join ends must not be in the way.
#[test]
fn a_chapter_at_the_end_of_an_input_is_left_out() {
    for count in [10, 20] {
        // That is 3,336,666.7 and 6,673,333.3 units of 100 ns.
        let end = count as u64 * 10_010_000 / 30;
        let pictures = video(count);
        let samples = pictures.samples.iter().map(|s| Stated { duration: 1001, shift: 0, ..*s }).collect();
        let pictures = TestTrack { timescale: 30000, samples, edits: vec![], ..pictures };
        for last in [end - 1, end, end + 1] {
            let marks = [Mark { start: 0, title: b"a" }, Mark { start: last, title: b"b" }];
            let mut file = progressive(&[pictures.clone()]);
            insert(&mut file, &[b"moov"], &boxed(b"udta", &boxed(b"chpl", &chapters::written(&marks).unwrap())));
            let input = TestFile::new(&file);
            for inputs in 2..7 {
                let (report, output) = succeed("join", &vec![input.path(); inputs]);
                assert!(report.contains("chapter_marks"), "{last}, {inputs}: {report}");
                let begins = chapters_of(&output).into_iter().filter(|m| m.1 == "a").count();
                assert_eq!(begins, inputs, "{last}");
            }
        }
    }
}

/// These samples say something about the time that passes while they last: a
/// timecode counts from the start of its sample, measured values are spread
/// over it, and a karaoke text states when the next word comes. If they stated
/// a shorter time, that would begin anew or be squeezed.
#[test]
fn a_sample_with_times_of_its_own_keeps_its_duration() {
    let one = |handler, entry, units| TestTrack {
        handler,
        entries: vec![boxed(entry, &[0; 26])],
        units,
        ..subtitles(&[1000])
    };
    let karaoke = [b"\0\x02ab", &boxed(b"krok", &[0; 14])[..]].concat();
    for (track, is_whole) in [
        (one(b"tmcd", b"tmcd", vec![vec![0; 12]]), true),
        (one(b"meta", b"gpmd", vec![vec![0; 12]]), true),
        (one(b"clcp", b"c608", vec![vec![0; 12]]), true),
        (one(b"sbtl", b"tx3g", vec![karaoke]), true),
        (one(b"sbtl", b"tx3g", vec![b"\0\x0aabcdefghij".to_vec()]), false),
    ] {
        let size = track.units[0].len() as u32;
        let track = TestTrack { samples: vec![Stated { size, ..track.samples[0] }], ..track };
        let name = String::from_utf8_lossy(&track.entries[0][4..8]).into_owned();
        let input = TestFile::new(&progressive(&[video(30), track]));
        let (report, output) = succeed("cut", &[input.path(), "--start", "0.5"]);
        let track = &output.tracks[1];
        assert_eq!(track.samples.durations().from(0).collect::<Vec<_>>(), [if is_whole { 1000 } else { 500 }], "{name}");
        let begin = track.edits.as_ref().map_or(0, |edits| edits[0].media_time);
        assert_eq!(begin, if is_whole { 500 } else { 0 }, "{name}: {report}");
        let (_, output) = succeed("cut", &[input.path(), "--start", "0", "--end", "0.5"]);
        let stated: Vec<_> = output.tracks[1].samples.durations().from(0).collect();
        // The end of a karaoke text can be cut off. Nothing counts from there.
        let is_text = name == "tx3g";
        assert_eq!(stated, [if is_text { 500 } else { 1000 }], "{name}");
    }
}

/// The documents of TTML state times that count from the start of the track.
/// They are only right as long as nothing moves.
#[test]
fn documents_that_count_from_the_start_of_the_track_are_not_moved() {
    let documents = TestTrack { handler: b"subt", entries: vec![boxed(b"stpp", &[0; 16])], ..subtitles(&[500, 500]) };
    let input = TestFile::new(&progressive(&[video(30), documents]));
    let (_, output) = succeed("remux", &[input.path()]);
    assert_eq!(output.tracks.len(), 2);
    for (program, arguments) in [("cut", vec!["--start", "0.5"]), ("join", vec![input.path()])] {
        let error = fail(program, &[&[input.path()], &arguments[..]].concat());
        assert!(error.contains("unsupported_track_type") && error.contains("'stpp'"), "{error}");
    }
}

/// Hint tracks state where the samples of other tracks lie. extract does not
/// copy them, so it can read such a file.
#[test]
fn tracks_that_refer_to_other_samples_are_refused() {
    let hints = TestTrack { handler: b"hint", entries: vec![boxed(b"rtp ", &[0; 16])], ..subtitles(&[1000]) };
    let input = TestFile::new(&progressive(&[video(8), sound(12), hints]));
    for (program, arguments) in [("remux", vec![]), ("cut", vec!["--start", "0"]), ("join", vec![input.path()])] {
        let error = fail(program, &[&[input.path()], &arguments[..]].concat());
        assert!(error.contains("unsupported_track_type") && error.contains("\"handler\":\"hint\""), "{error}");
    }
    let (_, output) = succeed("extract", &[input.path()]);
    assert_eq!(output.tracks.len(), 1);
}

/// A track can end earlier than the others, or begin later. It plays nothing
/// then, which is no reason to refuse the range.
#[test]
fn cut_keeps_a_track_that_plays_nothing_in_the_range() {
    // The pictures are there from 0.0333 to 0.3333 s, the sound from 0.1 to 0.356 s.
    let pause = TestTrack { edits: vec![(1600, -1, NORMAL), (9 * 1600, 1024, NORMAL)], ..video(12) };
    let input = TestFile::new(&progressive(&[pause, late()]));
    for (range, is_empty) in [(["0.05", "0.09"], [false, true]), (["0.34", "0.35"], [true, false])] {
        let arguments = [input.path(), "--start", range[0], "--end", range[1]];
        let (report, output) = succeed("cut", &arguments);
        let nothing = (0..2).map(|track| output.tracks[track].samples.count() == 0 && played(&output, track).is_empty());
        assert_eq!(nothing.collect::<Vec<_>>(), is_empty, "{range:?}");
        assert!(report.replace(' ', "").contains("\"samples\":0,\"duration\":0.000000"), "{report}");
        // Such a file can be joined with others.
        let part = TestFile::new(&[]);
        assert!(run("cut", &[&arguments[..], &["--overwrite", "--output", part.path()]].concat()).status.success());
        let (_, joined) = succeed("join", &[part.path(), input.path()]);
        let whole = Movie::open(input.path()).unwrap();
        for track in 0..2 {
            let shown = played(&output, track).len() + played(&whole, track).len();
            assert_eq!(played(&joined, track).len(), shown, "{range:?}");
        }
    }
    let error = fail("cut", &[input.path(), "--start", "0", "--end", "0.02"]);
    assert!(error.contains("\"range_out_of_bounds\""), "{error}");
}

/// What is cut away but still in the file is part of the report.
#[test]
fn cut_states_what_it_hides() {
    let pictures = TestFile::new(&progressive(&[video(12)]));
    let both = TestFile::new(&progressive(&[video(12), sound(20)]));
    let sound = TestFile::new(&progressive(&[sound(20)]));
    // The movie begins before its first picture, and ends after the last one.
    let plays = |length: u32, media| {
        let edits = vec![(length * 1600, media, NORMAL)];
        TestFile::new(&progressive(&[TestTrack { edits, ..video(12) }]))
    };
    let (early, long) = (plays(10, 0), plays(14, 1024));
    let cases = [
        // The pictures 4 and 5 of 1/30 s. The picture that is shown behind the
        // last one is decoded in front of it.
        (&pictures, vec!["--start", "0.2", "--end", "0.23"], "0.066667", "0.000000"),
        (&pictures, vec!["--start", "0.2", "--end", "0.2"], "", ""),
        (&pictures, vec!["--start", "0.17", "--end", "0.2"], "0.033333", "0.033333"),
        (&pictures, vec!["--start", "0.2", "--end", "0.23", "--lead-in", "show"], "0.000000", "0.000000"),
        (&pictures, vec!["--start", "0.2", "--end", "0.23", "--lead-in", "hide"], "0.066667", "0.000000"),
        (&pictures, vec!["--start", "0"], "0.000000", "0.000000"),
        (&early, vec!["--start", "0", "--end", "0.2"], "0.000000", "0.000000"),
        (&long, vec!["--start", "0"], "0.000000", "0.000000"),
        // The track that hides most counts: here the sound, from 0.106667 s on.
        (&both, vec!["--start", "0.2", "--end", "0.23"], "0.093333", "0.001333"),
        // One frame of 1024 samples in front, and parts of the first and the last.
        (&sound, vec!["--start", "0.05", "--end", "0.06"], "0.028667", "0.004000"),
    ];
    for (input, range, before, after) in cases {
        let arguments = [&[input.path()], &range[..]].concat();
        if before.is_empty() {
            assert!(fail("cut", &arguments).contains("\"invalid_range\""));
            continue;
        }
        let (report, _) = succeed("cut", &arguments);
        let expected = format!("\"hidden_before\":{before},\"hidden_between\":0.000000,\"hidden_after\":{after}");
        assert!(report.replace(char::is_whitespace, "").contains(&expected), "{range:?}: {report}");
    }
    // The movie leaves out the pictures 3 to 6, and shows the picture 8 twice.
    // It also repeats the picture 1, which lies within the first part.
    let part = |pictures: u32, first: i32| (pictures * 1600, 1024 + first * 512, NORMAL);
    let edits = vec![part(3, 0), part(1, 1), part(2, 7), part(4, 8)];
    let parts = TestFile::new(&progressive(&[TestTrack { edits, ..video(12) }]));
    let (report, _) = succeed("cut", &[parts.path(), "--start", "0"]);
    let expected = "\"hidden_before\":0.000000,\"hidden_between\":0.133333,\"hidden_after\":0.000000";
    assert!(report.replace(char::is_whitespace, "").contains(expected), "{report}");
    let unknown = run("cut", &[pictures.path(), "--start", "0", "--lead-in", "drop", "--output", "never"]);
    assert_eq!(unknown.status.code(), Some(2));
}

/// The file counts time in units of 2.6 microseconds. A requested time 0.8
/// microseconds from the appearance of a picture is another time all the same.
#[test]
fn cut_distinguishes_times_that_the_file_cannot_state() {
    let input = TestFile::new(&progressive(&[video(12), sound(20)]));
    let sound = TestFile::new(&progressive(&[sound(20)]));
    let cases = [
        // The second sync picture appears at 4 / 30 s.
        (&input, "0.1333325", "--end", "0.2", "0.100000", "0.200000"),
        (&input, "0.1333329", "--end", "0.2", "0.133333", "0.200000"),
        // A picture appears at 0.1 s.
        (&input, "0", "--end", "0.1000004", "0.000000", "0.100000"),
        (&input, "0", "--end", "0.1000008", "0.000000", "0.133333"),
        (&input, "0.0000013", "--duration", "0.0999995", "0.000000", "0.133333"),
        // 0.48 and 0.96 units of 1 / 48000 s.
        (&sound, "0.00001", "--duration", "0.00001", "0.000000", "0.000021"),
    ];
    for (input, start, option, value, from, to) in cases {
        let (report, _) = succeed("cut", &[input.path(), "--start", start, option, value]);
        let expected = [format!("\"actual_start\":{from}"), format!("\"actual_end\":{to}")];
        assert!(expected.iter().all(|e| report.contains(e)), "{start} {option} {value}: {report}");
    }
    // A range without a unit, and one that begins less than half a unit before
    // the end of the file.
    for (start, end, code) in [("0.1", "0.100001", "invalid_range"), ("0.426666", "0.43", "range_out_of_bounds")] {
        let error = fail("cut", &[sound.path(), "--start", start, "--end", end]);
        assert!(error.contains(&format!("\"{code}\"")), "{error}");
    }
}

#[test]
fn sound_does_not_drift_from_the_pictures_in_a_joined_file() {
    // The encoder put one frame in front, and the last frame is not full.
    let clip = TestTrack { edits: vec![(12800, 1024, NORMAL)], ..sound(14) };
    let input = TestFile::new(&progressive(&[video(8), clip.clone()]));
    let (report, output) = succeed("join", &[input.path(); 20]);
    assert!(report.contains("\"total_duration\":5.333333"), "{report}");
    let (pictures, sound) = (played(&output, 0), played(&output, 1));
    for i in 0..20 {
        let start = i as i128 * 12800;
        assert_eq!((pictures[i * 8].1, &pictures[i * 8].0), (start, &video(8).payload(0)));
        let first = sound.iter().find(|s| s.1 == start).unwrap();
        assert_eq!((&first.0, first.2 - first.1), (&clip.payload(1), 1024));
    }
}

#[test]
fn clips_that_state_other_bit_rates_can_be_joined() {
    let clip = |rate| TestFile::new(&progressive(&[TestTrack { entries: vec![mp4a(rate)], ..sound(9) }]));
    let (a, b) = (clip(128000), clip(127431));
    let (_, output) = succeed("join", &[a.path(), b.path()]);
    assert_eq!(output.tracks[0].samples.count(), 18);
}

#[test]
fn a_decoder_must_not_keep_parameter_sets_for_the_next_input() {
    // The second picture brings another PPS with the number of the first one.
    let unit = |content: &[u8]| [&words(&[content.len() as u32])[..], content].concat();
    let picture = unit(&[0x65, 1, 2, 3]);
    let samples = [picture.clone(), [unit(&[0x68, 0xC0, 8, 8]), picture].concat()];
    let stated = |s: &Vec<u8>| Stated { size: s.len() as u32, duration: 512, shift: 0, sync: true };
    let mut file = progressive(&[TestTrack { samples: samples.iter().map(stated).collect(), ..video(2) }]);
    let data = samples.concat();
    file[ftyp().len() + 8..][..data.len()].copy_from_slice(&data);
    let input = TestFile::new(&file);
    let error = fail("join", &[input.path(), input.path()]);
    assert!(error.contains("\"incompatible_streams\"") && error.contains("\"field\":\"parameter_sets\""), "{error}");
}

/// A file with `count` frames of uncompressed sound, 4 bytes each, and those
/// bytes. QuickTime states the size 1 for each of them.
fn uncompressed(count: u32, edits: &[(u32, i32, u32)]) -> (Vec<u8>, Vec<u8>) {
    let mut fields = vec![0; 28];
    fields[7] = 1;
    fields[17] = 2;
    fields[19] = 16;
    fields[24..26].copy_from_slice(&48000u16.to_be_bytes());
    let entry = boxed(b"sowt", &fields);
    let table = |typ, rows: &[u32]| full(typ, 0, 0, &words(rows));
    let data: Vec<u8> = (0..4 * count).map(|i| (i * 31 >> 3) as u8).collect();
    let track = TestTrack { entries: vec![entry], samples: Vec::new(), edits: edits.to_vec(), ..sound(0) };
    // The builder states one chunk per sample. Here the tables follow behind
    // its empty ones, so rename those.
    let mut file = progressive(&[TestTrack {
        more: [
            table(b"stts", &[1, count, 1]),
            table(b"stsc", &[1, 1, count, 1]),
            table(b"stsz", &[1, count]),
            table(b"stco", &[1, ftyp().len() as u32 + 8]),
        ]
        .concat(),
        ..track
    }]);
    for typ in [b"stts", b"ctts", b"stsc", b"stsz", b"stco"] {
        let at = file.windows(4).position(|w| w == typ).unwrap();
        file[at..at + 4].copy_from_slice(b"free");
    }
    // Put the data into the empty `mdat` box.
    let start = ftyp().len();
    ([&file[..start], &boxed(b"mdat", &data), &file[start + 8..]].concat(), data)
}

#[test]
fn uncompressed_sound_is_extracted_completely() {
    let (file, data) = uncompressed(4800, &[]);
    let input = TestFile::new(&file);
    let (_, output) = succeed("extract", &[input.path()]);
    assert_eq!(output.media_bytes(), data.len() as u64);
    assert_eq!(played(&output, 0).into_iter().flat_map(|p| p.0).collect::<Vec<_>>(), data);
}

/// Each frame of uncompressed sound is a sample. So a movie that plays a few
/// seconds of it twenty times shows more samples than anything can go through
/// one by one.
#[test]
fn uncompressed_sound_can_be_repeated() {
    let count = 900_000;
    let (file, data) = uncompressed(count, &[(count, 0, NORMAL); 20]);
    let input = TestFile::new(&file);
    let all = |bytes: &[u8]| {
        let path = TestFile::new(bytes);
        let (report, output) = succeed("cut", &[path.path(), "--start", "0"]);
        assert!(report.contains("\"actual_end\":375"), "{report}");
        output
    };
    let output = all(&file);
    assert_eq!((output.media_bytes(), output.tracks[0].edits.as_ref().unwrap().len()), (data.len() as u64, 20));
    // From 1 s in front of the end of the first repetition to 1 s behind it.
    let (_, output) = succeed("cut", &[input.path(), "--start", "17.75", "--end", "19.75"]);
    let frames: Vec<Vec<u8>> = played(&output, 0).into_iter().map(|p| p.0).collect();
    let (front, back) = (&data[data.len() - 4 * 48_000..], &data[..4 * 48_000]);
    assert!(frames.concat() == [front, back].concat());
}

/// The last picture can state that it lasts for no time. It appears when the
/// other pictures end, and stays on the screen.
#[test]
fn a_last_picture_without_a_duration_is_kept() {
    let mut pictures = TestTrack { edits: vec![(7 * 1600, 1024, NORMAL)], ..video(8) };
    pictures.samples[7].duration = 0;
    let last = pictures.payload(7);
    let input = TestFile::new(&progressive(&[pictures.clone(), sound(25)]));
    let end = 25 * 1024;

    let (_, output) = succeed("remux", &[input.path()]);
    assert_eq!(played(&output, 0)[6..], [(pictures.payload(5), 9600, 11200), (last.clone(), 11200, 11200)]);
    // It is part of a range that ends later than it appears, and of the whole
    // file.
    let alone = TestFile::new(&progressive(&[pictures.clone()]));
    let cases = [
        (&input, "0.43", 8),
        (&input, "0.233334", 8),
        (&input, "0.233333", 7),
        (&input, "0.2333", 7),
        (&alone, "5", 8),
        (&alone, "0.233333", 8),
        (&alone, "0.2333", 7),
    ];
    for (file, to, count) in cases {
        let (_, output) = succeed("cut", &[file.path(), "--start", "0", "--end", to]);
        let shown = played(&output, 0);
        assert_eq!((shown.len(), shown.last().unwrap().0 == last), (count, count == 8), "{to}");
    }
    // Decoding begins at the last sync picture, as for every other picture.
    for (start, more, from) in [
        ("0.2", &[][..], 9600),
        ("0.233333", &[], 11200),
        ("0.2", &["--lead-in", "show"], 6400),
        ("0.233333", &["--lead-in", "show"], 6400),
    ] {
        let (report, output) = succeed("cut", &[&[input.path(), "--start", start], more].concat());
        assert!(report.contains(&format!("\"actual_start\":{:.6}", from as f64 / 48000.0)), "{report}");
        assert_eq!(output.tracks[0].samples.count(), 4);
        assert_eq!(played(&output, 0).last(), Some(&(last.clone(), 11200 - from, 11200 - from)));
    }
    // Alone, it appears when the movie ends, which is no time to start at.
    for lead_in in ["hide", "show"] {
        let error = fail("cut", &[alone.path(), "--start", "0.233333", "--lead-in", lead_in]);
        assert!(error.contains("\"range_out_of_bounds\""), "{error}");
    }
    // Behind it there is only sound, and then nothing.
    let (_, output) = succeed("cut", &[input.path(), "--start", "0.3"]);
    assert_eq!((output.tracks[0].samples.count(), played(&output, 0).len()), (0, 0));
    let error = fail("cut", &[input.path(), "--start", "0.6"]);
    assert!(error.contains("\"range_out_of_bounds\""), "{error}");

    // In a joined file, it stays until the next input begins.
    let (_, output) = succeed("join", &[input.path(), input.path()]);
    let shown = played(&output, 0);
    assert_eq!((shown.len(), &shown[7], &shown[15]), (16, &(last.clone(), 11200, end), &(last.clone(), end + 11200, end + 11200)));
    // It is not seen if that one begins at once, even with a pause.
    let later = TestTrack { edits: vec![(1600, -1, NORMAL), (8 * 1600, 1024, NORMAL)], ..video(8) };
    for second in [video(8), later] {
        let start = if second.edits.len() > 1 { 12800 } else { 11200 };
        let second = TestFile::new(&progressive(&[second]));
        let (_, output) = succeed("join", &[alone.path(), second.path()]);
        let shown = played(&output, 0);
        assert_eq!((shown.len(), shown[6].2, shown[7].1), (15, 11200, start));
    }
}

/// A file with nothing but such a picture, beside sound.
#[test]
fn a_single_picture_without_a_duration_is_kept() {
    let mut picture = TestTrack { edits: Vec::new(), ..video(1) };
    picture.samples[0] = Stated { size: 40, duration: 0, shift: 0, sync: true };
    let input = TestFile::new(&progressive(&[picture.clone(), sound(20)]));
    let payload = picture.payload(0);
    let (_, output) = succeed("remux", &[input.path()]);
    assert_eq!(played(&output, 0), [(payload.clone(), 0, 0)]);
    for end in ["0.2", "0.5"] {
        let (report, output) = succeed("cut", &[input.path(), "--start", "0", "--end", end]);
        assert!(report.contains("\"actual_start\":0.000000"), "{report}");
        assert_eq!(played(&output, 0), [(payload.clone(), 0, 0)]);
    }
    // The first one is shown until the second input begins. The pictures count
    // in units of 3.1 / 48000 s, so that joint can lie half of one beside its
    // place.
    let (_, output) = succeed("join", &[input.path(), input.path()]);
    let shown: Vec<_> = played(&output, 0).into_iter().map(|p| (p.0 == payload, p.1, p.2)).collect();
    let [(true, 0, end), (true, start, stop)] = shown[..] else { panic!("{shown:?}") };
    assert!(end == start && start == stop && (20479..20482).contains(&start), "{shown:?}");
}

/// An edit list of a few kilobytes can ask for more samples than any program
/// gets through.
#[test]
fn an_edit_list_that_repeats_the_media_without_end_is_refused() {
    let all = video(4096).edits[0];
    let input = TestFile::new(&progressive(&[TestTrack { edits: vec![all; 4100], ..video(4096) }]));
    for (program, arguments) in [("remux", &[][..]), ("cut", &["--start", "1"])] {
        let error = fail(program, &[&[input.path()], arguments].concat());
        assert!(error.contains("\"unsupported_edit_list\""), "{error}");
    }
}

#[test]
fn a_broken_input_leaves_no_output() {
    let good = progressive(&[video(8), sound(12)]);
    let input = TestFile::new(&good[..good.len() - 40]);
    for (program, arguments) in [("remux", &[][..]), ("cut", &["--start", "0"]), ("extract", &[]), ("join", &[input.path()])] {
        let error = fail(program, &[&[input.path()], arguments].concat());
        assert!(error.contains("\"corrupt_file\""), "{error}");
    }
}
