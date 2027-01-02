use super::*;
use crate::test_files::*;

fn open(content: &[u8]) -> R<Movie> {
    Movie::open(TestFile::new(content).path())
}

/// The model of the samples of a track, with their bytes instead of their
/// positions.
fn samples(movie: &Movie, track: usize) -> Vec<(Vec<u8>, i64, u32, i32, bool)> {
    let samples = movie.tracks[track].samples.iter();
    let read = |s: Sample| {
        let mut bytes = vec![0; s.size as usize];
        movie.read(s.offset, &mut bytes).unwrap();
        (bytes, s.time, s.duration, s.shift, s.sync)
    };
    samples.map(read).collect()
}

fn stated(track: &TestTrack) -> Vec<(Vec<u8>, i64, u32, i32, bool)> {
    let mut time = 0;
    let sample = |(i, s): (usize, &Stated)| {
        time += s.duration as i64;
        (track.payload(i), time - s.duration as i64, s.duration, s.shift, s.sync)
    };
    track.samples.iter().enumerate().map(sample).collect()
}

/// The pieces of a track in seconds: start, end, and time in the media.
fn pieces(movie: &Movie, track: usize) -> Vec<(f64, f64, f64)> {
    let clock = movie.clock;
    let seconds = |t| (clock.seconds(t) * 1e6).round() / 1e6;
    let line = movie.timeline(track, clock);
    line.pieces.iter().map(|p| (seconds(p.start), seconds(p.end), seconds(p.media))).collect()
}

fn code(result: R<Movie>) -> String {
    result.err().map(|e| e.code).unwrap_or_default()
}

fn replace(content: &mut [u8], from: &[u8], to: &[u8]) {
    let found: Vec<usize> = (0..content.len()).filter(|&i| content[i..].starts_with(from)).collect();
    assert_eq!(found.len(), 1, "{:?}", String::from_utf8_lossy(from));
    content[found[0]..found[0] + to.len()].copy_from_slice(to);
}

#[test]
fn tables_state_the_samples() {
    let (v, s) = (video(8), sound(6));
    let movie = open(&progressive(&[v.clone(), s.clone()])).unwrap();
    assert_eq!((samples(&movie, 0), samples(&movie, 1)), (stated(&v), stated(&s)));
    assert_eq!((movie.timescale, movie.fragmented, movie.faststart(), movie.start), (48000, false, false, 0));
    let of = |i: usize| (movie.tracks[i].kind, movie.tracks[i].codec.clone());
    assert_eq!((of(0), of(1)), (("video", "h264".to_string()), ("audio", "aac".to_string())));
    assert_eq!((movie.tracks[0].width, movie.tracks[0].height), (Some(320), Some(180)));
    assert_eq!((movie.tracks[1].sample_rate, movie.tracks[1].channels), (Some(48000), Some(2)));
    assert_eq!(movie.media_bytes(), (v.data().len() + s.data().len()) as u64);
    assert_eq!(movie.unreferenced_bytes(), 0);
    assert_eq!(pieces(&movie, 0), [(0.0, 0.266667, 0.066667)]);
    assert_eq!(pieces(&movie, 1), [(0.0, 0.128, 0.0)]);
}

/// Two fragments with both tracks. `addressing` is how they state where the
/// samples are.
fn fragmented(addressing: &str) -> (Vec<u8>, TestTrack, TestTrack) {
    let (v, s) = (video(8), sound(6));
    let mut file = initialization(&[v.clone(), s.clone()], &[[1, 512, 0, 0], [1, 1024, 0, 0x0200_0000]]);
    for part in 0..2 {
        let start = file.len() as u64;
        let (pictures, frames) = (part * 4..part * 4 + 4, part * 3..part * 3 + 3);
        let bytes = |t: &TestTrack, r: std::ops::Range<usize>| r.flat_map(|i| t.payload(i)).collect::<Vec<_>>();
        let (first, second) = (bytes(&v, pictures.clone()), bytes(&s, frames.clone()));
        let row = |i: usize| {
            let Stated { size, shift, sync, .. } = v.samples[i];
            words(&[size, if sync { 0x0200_0000 } else { 0x0101_0000 }, shift as u32])
        };
        let rows: Vec<u8> = pictures.clone().flat_map(row).collect();
        let sizes: Vec<u8> = frames.clone().flat_map(|i| words(&[s.samples[i].size])).collect();
        let (time, sound_time) = (part as u32 * 2048, part as u32 * 3072);
        let fragment = |size: u32| {
            let data = size + 8;
            let traf = |id: u32, time: u32, offset: u32, fields: u32, rows: &[u8]| {
                let (base, flags) = match addressing {
                    "the file" => ([words(&[id]), start.to_be_bytes().to_vec()].concat(), 1),
                    "the fragment" => (words(&[id]), 0x2_0000),
                    _ => (words(&[id]), 0),
                };
                let count = rows.len() as u32 / 4 / if fields == 0xE00 { 3 } else { 1 };
                // Without an offset, the samples follow the preceding ones.
                let follows = addressing == "nothing" && id == 2;
                // The second track counts from the end of the data of the first.
                let offset = if addressing == "the preceding track" && id == 2 { 0 } else { offset };
                let run = if follows { words(&[count]) } else { words(&[count, offset]) };
                let run = full(b"trun", 0, fields | !follows as u32, &[&run, rows].concat());
                let tfdt = full(b"tfdt", 0, 0, &words(&[time]));
                boxed(b"traf", &[full(b"tfhd", 0, flags, &base), tfdt, run].concat())
            };
            vec![traf(1, time, data, 0xE00, &rows), traf(2, sound_time, data + first.len() as u32, 0x200, &sizes)]
        };
        file.extend(moof(fragment));
        file.extend(boxed(b"mdat", &[&first[..], &second].concat()));
    }
    (file, v, s)
}

#[test]
fn fragments_give_the_same_model_as_tables() {
    for addressing in ["the file", "the fragment", "the preceding track", "nothing"] {
        let (file, v, s) = fragmented(addressing);
        let movie = open(&file).unwrap();
        assert!(movie.fragmented && movie.start == 0, "{addressing}");
        assert_eq!(samples(&movie, 0), stated(&v), "{addressing}");
        assert_eq!(samples(&movie, 1), stated(&s), "{addressing}");
        assert_eq!(movie.unreferenced_bytes(), 0, "{addressing}");
        assert_eq!(pieces(&movie, 0), [(0.0, 0.266667, 0.066667)], "{addressing}");
    }
}

/// A fragment of one track whose samples have 10 bytes. `tfhd` and `trun` are
/// flags and fields behind the track number and the number of samples.
fn single(time: Option<u32>, tfhd: (u32, &[u32]), trun: (u32, u32, &[u32])) -> Vec<u8> {
    let build = |size: u32| {
        let header = full(b"tfhd", 0, 0x2_0000 | tfhd.0, &words(&[&[1], tfhd.1].concat()));
        let time = time.map_or(Vec::new(), |t| full(b"tfdt", 0, 0, &words(&[t])));
        let run = full(b"trun", 0, 1 | trun.0, &words(&[&[trun.1, size + 8], trun.2].concat()));
        vec![boxed(b"traf", &[header, time, run].concat())]
    };
    [moof(build), boxed(b"mdat", &vec![7; 10 * trun.1 as usize])].concat()
}

fn durations_and_syncs(movie: &Movie) -> Vec<(u32, bool)> {
    movie.tracks[0].samples.iter().map(|s| (s.duration, s.sync)).collect()
}

#[test]
fn durations_of_no_samples_are_not_read() {
    // ffmpeg 9.1 writes this for PCM in fragments of a QuickTime file.
    let durations = full(b"stts", 0, 0, &words(&[1, 20480, 1]));
    let track = TestTrack { more: durations, edits: Vec::new(), ..video(0) };
    let mut start = initialization(&[track], &[[1, 512, 10, 0]]);
    replace(&mut start, &full(b"stts", 0, 0, &[0; 4]), &boxed(b"free", &[0; 8]));
    assert_eq!(open(&start).unwrap().tracks[0].samples, Samples::default());
    // Chunks of samples that are not there are a contradiction.
    let chunk = [full(b"stsc", 0, 0, &words(&[1, 1, 1, 1])), full(b"stco", 0, 0, &words(&[1, 8]))].concat();
    let track = TestTrack { more: chunk, edits: Vec::new(), ..video(0) };
    let mut start = initialization(&[track], &[[1, 512, 10, 0]]);
    replace(&mut start, &full(b"stsc", 0, 0, &[0; 4]), &boxed(b"free", &[0; 8]));
    replace(&mut start, &full(b"stco", 0, 0, &[0; 4]), &boxed(b"free", &[0; 8]));
    assert_eq!(code(open(&start)), "invalid_header");
}

#[test]
fn a_run_overrides_the_fragment_and_that_overrides_the_movie() {
    let start = initialization(&[TestTrack { edits: Vec::new(), ..video(0) }], &[[1, 100, 10, 0x0101_0000]]);
    let with = |tfhd: (u32, &[u32]), trun: (u32, u32, &[u32])| {
        durations_and_syncs(&open(&[start.clone(), single(None, tfhd, trun)].concat()).unwrap())
    };
    assert_eq!(with((0, &[]), (0, 2, &[])), [(100, false), (100, false)]);
    assert_eq!(with((0x8, &[200]), (0, 2, &[])), [(200, false), (200, false)]);
    assert_eq!(with((0x28, &[200, 0x0200_0000]), (0, 2, &[])), [(200, true), (200, true)]);
    // The flags of the first sample, and then a duration per sample.
    assert_eq!(with((0x8, &[200]), (0x104, 2, &[0x0200_0000, 31, 32])), [(31, true), (32, false)]);
    assert_eq!(with((0, &[]), (0x400, 2, &[0x0101_0000, 0])), [(100, false), (100, true)]);
}

#[test]
fn the_decode_time_of_a_fragment_ends_the_sample_in_front_of_it() {
    let start = initialization(&[TestTrack { edits: Vec::new(), ..video(0) }], &[[1, 512, 10, 0]]);
    let after = |time| open(&[start.clone(), single(Some(0), (0, &[]), (0, 2, &[])), single(time, (0, &[]), (0, 1, &[]))].concat());
    let durations = |time| after(time).unwrap().tracks[0].samples.iter().map(|s| s.duration).collect::<Vec<_>>();
    assert_eq!(durations(None), [512, 512, 512]);
    assert_eq!(durations(Some(1024)), [512, 512, 512]);
    assert_eq!(durations(Some(1000)), [512, 488, 512]);
    assert_eq!(durations(Some(9000)), [512, 8488, 512]);
    assert_eq!(code(after(Some(511))), "invalid_header");
}

#[test]
fn a_live_recording_begins_at_its_first_sample() {
    let (mut file, ..) = fragmented("the fragment");
    let mut at = 0;
    let hour = [3600 * 15360, 3600 * 48000 + 4800];
    let mut number = 0;
    while let Some(next) = (at..file.len() - 4).find(|&i| file[i..].starts_with(b"tfdt")) {
        let value = u32_at(&file, next + 8).unwrap();
        put(&mut file, next + 8, value + hour[number % 2]);
        (at, number) = (next + 12, number + 1);
    }
    // The edit list of the video would hide everything.
    let from = inside(&file, b"edts") - 4;
    file[from..from + 4].copy_from_slice(b"free");
    let movie = open(&file).unwrap();
    // The first picture appears 1024 / 15360 s after its decode time, and the
    // sound begins 0.1 s after that time.
    assert_eq!(movie.clock.seconds(movie.start), 3600.0 + 1024.0 / 15360.0);
    let (picture, sound) = (pieces(&movie, 0)[0].0, pieces(&movie, 1)[0].0);
    assert_eq!((picture, sound), (0.0, 0.033333));
}

#[test]
fn an_edit_list_states_what_is_played_and_when() {
    let with = |edits: &[(u32, i32, u32)]| {
        let track = TestTrack { edits: edits.to_vec(), ..sound(10) };
        let movie = open(&progressive(&[track])).unwrap();
        (pieces(&movie, 0), movie.tracks[0].changes_speed())
    };
    assert_eq!(with(&[(4800, -1, NORMAL), (7200, 1024, NORMAL)]), (vec![(0.1, 0.25, 0.021333)], false));
    let twice = vec![(0.0, 0.1, 0.1), (0.1, 0.15, 0.0)];
    assert_eq!(with(&[(4800, 4800, NORMAL), (2400, 0, NORMAL)]), (twice, false));
    // The length 0 stands for the rest of the media in the last edit only.
    assert_eq!(with(&[(0, 4800, NORMAL)]), (vec![(0.0, 0.113333, 0.1)], false));
    assert_eq!(with(&[(0, 4800, NORMAL), (4800, 0, NORMAL)]), (vec![(0.0, 0.1, 0.0)], false));
    // Nothing is played behind the end of the media.
    assert_eq!(with(&[(48000, 4800, NORMAL)]), (vec![(0.0, 0.113333, 0.1)], false));
    assert_eq!(with(&[(48000, 48000, NORMAL)]), (vec![], false));
    assert_eq!(with(&[(4800, 0, 2 * NORMAL)]), (vec![(0.0, 0.1, 0.0)], true));
}

/// The media has 10,240 units. The item states that 8,000 of them are the
/// recording, with 2,112 in front of it.
#[test]
fn the_item_of_itunes_states_the_recording() {
    let good = [smpb(2112, 128, 8000)];
    let plays = |tracks: &[TestTrack], udta: &[u8]| -> Vec<[i64; 3]> {
        let mut file = progressive(tracks);
        insert(&mut file, &[b"moov"], udta);
        let movie = open(&file).unwrap();
        let units = |(start, end, media)| [start, end, media].map(|t: f64| (t * 48000.0).round() as i64);
        (0..tracks.len()).flat_map(|i| pieces(&movie, i)).map(units).collect()
    };
    let edited = |edits: &[(u32, i32, u32)], more: Vec<u8>| TestTrack { edits: edits.to_vec(), more, ..sound(10) };
    let with = |edits: &[(u32, i32, u32)]| plays(&[edited(edits, Vec::new())], &metadata(&good));

    // Without an edit list, and with one that only plays from the start.
    assert_eq!(with(&[]), [[0, 8000, 2112]]);
    assert_eq!(with(&[(10240, 0, NORMAL)]), [[0, 8000, 2112]]);
    assert_eq!(with(&[(0, 0, NORMAL)]), [[0, 8000, 2112]]);
    assert_eq!(with(&[(5000, 0, NORMAL)]), [[0, 5000, 2112]]);
    assert_eq!(with(&[(4800, -1, NORMAL), (10240, 0, NORMAL)]), [[4800, 12800, 2112]]);
    // An edit list that states more decides on its own.
    assert_eq!(with(&[(8000, 2112, NORMAL)]), [[0, 8000, 2112]]);
    assert_eq!(with(&[(5000, 1024, NORMAL)]), [[0, 5000, 1024]]);
    assert_eq!(with(&[(4800, 0, NORMAL), (2400, 0, NORMAL)]), [[0, 4800, 0], [4800, 7200, 0]]);
    assert_eq!(with(&[(5000, 0, 2 * NORMAL)]), [[0, 5000, 0]]);
    // With the sample groups, an edit list is a complete statement.
    assert_eq!(plays(&[edited(&[(10240, 0, NORMAL)], roll(10, 1))], &metadata(&good)), [[0, 10240, 0]]);
    assert_eq!(plays(&[edited(&[], roll(10, 1))], &metadata(&good)), [[0, 8000, 2112]]);

    // Numbers that do not describe this media, or not without doubt.
    let whole = [[0, 10240, 0]];
    let largest = smpb(u64::MAX, u64::MAX, u64::MAX);
    for wrong in [smpb(2112, 0, 8000), smpb(2112, 5000, 8000), smpb(2112, 8128, 0), smpb(60000, 0, 1000), largest] {
        assert_eq!(plays(&[sound(10)], &metadata(&[wrong])), whole);
    }
    assert_eq!(plays(&[sound(10)], &metadata(&[good.concat(), good.concat()])), whole);
    assert_eq!(plays(&[sound(10)], &metadata(&[item("iTunNORM", "0 840 80 1F40")])), whole);
    assert_eq!(plays(&[sound(10)], &metadata(&[item("iTunSMPB", "0 840 80 1F40")])), [[0, 8000, 2112]]);
    assert_eq!(plays(&[sound(10), sound(10)], &metadata(&good)), [[0, 10240, 0]; 2]);
    // The picture stays where it is.
    assert_eq!(plays(&[video(8), sound(10)], &metadata(&good)), [[0, 12800, 3200], [0, 8000, 2112]]);
    // QuickTime has no version and flags in front of the boxes in `meta`.
    let quicktime = boxed(b"udta", &boxed(b"meta", &boxed(b"ilst", &good.concat())));
    assert_eq!(plays(&[sound(10)], &quicktime), [[0, 8000, 2112]]);
}

#[test]
fn a_picture_is_shown_until_the_next_one_appears() {
    // Decoded as 0 1 2 3, shown as 0 2 1 3.
    let movie = open(&progressive(&[video(8)])).unwrap();
    let clock = movie.clock;
    let line = movie.timeline(0, clock);
    let shown = |line: &Timeline| -> Vec<(usize, i128, i128)> {
        let units = |t| clock.units(t, 15360) / 512;
        line.shown().map(|s| (s.sample, units(s.start), units(s.end))).collect()
    };
    let order = [0, 2, 1, 3, 4, 6, 5, 7];
    let expected: Vec<_> = order.iter().enumerate().map(|(i, &sample)| (sample, i as i128, i as i128 + 1)).collect();
    // The media presents the sample 2 at 1536 and the sample 1 at 2048.
    assert_eq!(movie.tracks[0].samples.iter().map(|s| s.composition()).collect::<Vec<_>>()[..3], [1024, 2048, 1536]);
    assert_eq!(shown(&line), expected);
    assert_eq!((line.last().unwrap().sample, line.span()), (7, Some(0..8)));

    let mut part = movie.timeline(0, clock);
    let picture = clock.ticks(512, 15360);
    part.clip(picture * 3 / 2, picture * 5 / 2, true);
    assert_eq!((part.last().unwrap().sample, part.span()), (1, Some(1..3)));
    assert_eq!(part.shown().map(|s| s.sample).collect::<Vec<_>>(), [2, 1]);
}

/// The definition of what is shown: goes through all samples for each piece.
fn by_definition(track: &TestTrack, line: &Timeline) -> Vec<Shown> {
    let (mut time, mut end, mut order) = (0, i64::MIN, Vec::new());
    for (i, s) in track.samples.iter().enumerate() {
        order.push((time + s.shift as i64, i));
        time += s.duration as i64;
        end = end.max(time + s.shift as i64);
    }
    order.sort();
    let mut shown = Vec::new();
    for (number, piece) in line.pieces.iter().enumerate() {
        let time_of = |units| piece.start + line.clock().ticks(units, track.timescale) - piece.media;
        for (k, &(appears, sample)) in order.iter().enumerate() {
            let next = order.get(k + 1).map_or(end, |next| next.0);
            let (start, stop) = (time_of(appears).max(piece.start), time_of(next).min(piece.end));
            // A last picture without a duration stays if nothing follows.
            let is_last = (k + 1, number + 1) == (order.len(), line.pieces.len());
            if start < stop || (is_last && appears == end && time_of(end) == piece.end) {
                shown.push(Shown { sample, start, end: stop });
            }
        }
    }
    shown
}

#[test]
fn the_picture_at_a_time_is_the_last_one_that_appeared() {
    let edits: [&[(u32, i32, u32)]; 7] = [
        &[],
        // Later than the first picture, which stays hidden.
        &[(8000, 2600, NORMAL)],
        // A late start, and a pause.
        &[(4800, -1, NORMAL), (4800, 1024, NORMAL), (9600, -1, NORMAL), (3200, 512, NORMAL)],
        // The same part twice, and a part of less than a picture.
        &[(4800, 3000, NORMAL), (4800, 3000, NORMAL), (160, 3100, NORMAL), (0, 0, NORMAL)],
        &[(1600, 1024, NORMAL), (160, -1, NORMAL), (1600, 100_000, NORMAL)],
        &[(1601, 1024, NORMAL), (1601, 2047, NORMAL), (1601, 3071, NORMAL)],
        &[(1600, 100_000, NORMAL)],
    ];
    let stated = |durations: &[u32], shifts: &[i32]| -> Vec<Stated> {
        let pairs = durations.iter().zip(shifts.iter().cycle());
        pairs.map(|(&duration, &shift)| Stated { size: 9, duration, shift, sync: true }).collect()
    };
    let media = [
        pictures(8),
        stated(&[512; 8], &[1024]),
        // Samples that last for no time, at the ends and in between.
        stated(&[0, 0, 500, 500, 0, 7, 1000, 1000, 1000, 0, 0, 2000, 0], &[0]),
        stated(&[500, 500, 500, 500, 500, 0, 0], &[1024]),
        stated(&[512, 512, 512, 0], &[0, 512, -512, 0]),
        stated(&[0], &[1100]),
        // The same composition time for several samples.
        stated(&[512; 8], &[1024, 512, 0, 1024]),
        stated(&[0, 300, 0, 0, 900, 0], &[600, 0, 700, 0]),
    ];
    for (samples, edits) in media.iter().flat_map(|m| edits.iter().map(move |e| (m, e))) {
        // The second timescale leads to the clock that rounds.
        for timescale in [15360, 4294967291] {
            let track = TestTrack { samples: samples.clone(), edits: edits.to_vec(), timescale, ..video(0) };
            let movie = open(&progressive(&[track.clone()])).unwrap();
            let clock = match timescale {
                15360 => movie.clock,
                _ => Clock::new([4294967291, 4294967279, 4294967231]),
            };
            let mut line = movie.timeline(0, clock);
            let shown: Vec<Shown> = line.shown().collect();
            assert_eq!(shown, by_definition(&track, &line), "{edits:?} {samples:?}");
            assert!(shown.windows(2).all(|s| s[0].end <= s[1].start && s[0].start < s[1].start), "{shown:?}");
            assert_eq!(shown.iter().map(|s| s.end - s.start).sum::<i128>(), line.played());
            let edges = shown.iter().flat_map(|s| [s.start - 1, s.start, s.start + 1, s.end - 1, s.end, s.end + 1]);
            for time in edges.chain([i128::MIN / 4, -1, 0, i128::MAX]) {
                let expected = shown.iter().filter(|s| s.start <= time).last();
                assert_eq!(line.shown_by(time).as_ref(), expected, "{time} {edits:?} {samples:?}");
            }
            assert_eq!(line.last().as_ref(), shown.last());
            let numbers = |shown: &[Shown]| shown.iter().map(|s| s.sample).min().zip(shown.iter().map(|s| s.sample + 1).max());
            assert_eq!(line.span().map(|s| (s.start, s.end)), numbers(&shown));

            // A part of it, whose ends lie next to those of the pictures.
            for (i, s) in shown.iter().enumerate() {
                let to = shown[(i + 2).min(shown.len() - 1)].end;
                for (from, to) in [(s.start, to), (s.start + 1, to), (s.end, to + 1), (s.end - 1, to - 1)] {
                    let mut part = movie.timeline(0, clock);
                    part.clip(from, to, true);
                    let left: Vec<Shown> = part.shown().collect();
                    assert_eq!(left, by_definition(&track, &part), "{from} {to} {edits:?} {samples:?}");
                    let cut = |s: &Shown| Shown { start: s.start.max(from), end: s.end.min(to), ..*s };
                    let seen = shown.iter().map(cut).filter(|s| s.start < s.end);
                    assert!(seen.eq(left.iter().copied().filter(|s| s.start < s.end)), "{from} {to} {left:?}");
                    let moment = |s: &&Shown| s.start == s.end && from <= s.start && s.start <= to;
                    assert_eq!(left.iter().find(moment), shown.iter().find(moment).or(by_definition(&track, &part).iter().find(moment)));
                }
            }
            line.clip(i128::MIN / 4, i128::MAX / 4, true);
            assert!(line.shown().eq(shown));
        }
    }
}

#[test]
fn a_last_sample_without_a_duration_appears_when_the_media_ends() {
    let shown = |rows: &[(u32, i32)], edits: &[(u32, i32)], part: Option<(i128, i128)>| -> Vec<(usize, i128, i128)> {
        let state = |&(duration, shift)| Stated { size: 9, duration, shift, sync: true };
        let edits = edits.iter().map(|e| (e.0, e.1, NORMAL)).collect();
        let track = TestTrack { samples: rows.iter().map(state).collect(), edits, ..video(0) };
        let movie = open(&progressive(&[track])).unwrap();
        let clock = movie.clock;
        let mut line = movie.timeline(0, clock);
        part.into_iter().for_each(|(from, to)| line.clip(from, to, true));
        let unit = clock.ticks(1, 15360);
        assert!(line.shown().all(|s| s.start % unit == 0 && s.end % unit == 0) || part.is_some());
        // Only the last piece can consist of nothing but that time.
        assert!(line.pieces.iter().rev().skip(1).all(|p| p.start < p.end));
        line.shown().map(|s| (s.sample, s.start / unit, s.end / unit)).collect()
    };
    // A unit has 1/15360 s, one of the edit list 1/48000 s.
    let rows = [(512, 0), (512, 0), (0, 0)];
    let all = [(0, 0, 512), (1, 512, 1024), (2, 1024, 1024)];
    assert_eq!(shown(&rows, &[], None), all);
    assert_eq!(shown(&[(0, 0)], &[], None), [(0, 0, 0)]);
    assert_eq!(shown(&[(0, 700)], &[(0, 700)], None), [(0, 0, 0)]);
    // It is the last one in presentation order: 0, 2, 1, 3.
    let reordered = [(512, 0), (512, 512), (512, -512), (0, 0)];
    assert_eq!(shown(&reordered, &[], None), [(0, 0, 512), (2, 512, 1024), (1, 1024, 1536), (3, 1536, 1536)]);
    // The edit list ends with the media, behind it, and in front of its end.
    assert_eq!(shown(&rows, &[(3200, 0)], None), all);
    assert_eq!(shown(&rows, &[(9600, 0)], None), all);
    assert_eq!(shown(&rows, &[(3150, 0)], None), [(0, 0, 512), (1, 512, 1008)]);
    // What follows replaces it, even if that is a pause.
    let again = |by| [(0, by, by + 512), (1, by + 512, by + 1024), (2, by + 1024, by + 1024)];
    assert_eq!(shown(&rows, &[(3200, 0), (3200, 0)], None), [&all[..2], &again(1024)].concat());
    assert_eq!(shown(&rows, &[(3200, 0), (1600, -1), (3200, 0)], None), [&all[..2], &again(1536)].concat());
    // Nothing but this sample, and nothing at all.
    assert_eq!(shown(&rows, &[(1600, 1024)], None), [(2, 0, 0)]);
    assert_eq!(shown(&rows, &[(1600, 1025)], None), []);
    // Such an edit in front of another one shows nothing.
    assert_eq!(shown(&rows, &[(0, 1024), (3200, 0)], None), all);
    assert_eq!(shown(&rows, &[(1600, 0), (0, 1024), (1600, -1)], None), all[..1]);
    assert_eq!(shown(&rows, &[(0, 1024), (1600, -1)], None), []);
    assert_eq!(shown(&rows, &[(1600, 1024), (3200, 0)], None), again(512));
    assert_eq!(shown(&rows, &[(1600, 1024), (1600, 1025)], None), [(2, 0, 0)]);

    let unit = open(&progressive(&[video(1)])).unwrap().clock.ticks(1, 15360);
    assert_eq!(shown(&rows, &[], Some((0, 1024 * unit))), all);
    assert_eq!(shown(&rows, &[], Some((512 * unit, 2000 * unit))), all[1..]);
    assert_eq!(shown(&rows, &[], Some((1024 * unit, 2000 * unit))), all[2..]);
    assert_eq!(shown(&rows, &[], Some((0, 1023 * unit))), [all[0], (1, 512, 1023)]);
    assert_eq!(shown(&rows, &[], Some((1024 * unit + 1, 2000 * unit))), []);
    // It can be left out where it appears, but not in front of that.
    let movie = open(&progressive(&[TestTrack {
        samples: rows.iter().map(|r| Stated { size: 9, duration: r.0, shift: r.1, sync: true }).collect(),
        edits: Vec::new(),
        ..video(0)
    }]))
    .unwrap();
    for (from, to, count) in [(0, 1024, 2), (1024, 1024, 0), (0, 1025, 3), (1024, 1025, 1)] {
        let mut line = movie.timeline(0, movie.clock);
        line.clip(from * unit, to * unit, false);
        assert_eq!((line.shown().count(), line.span().map_or(0, |s| s.end)), (count, if count == 2 { 2 } else { 3 * count.min(1) }));
        assert_eq!(line.piece_at(1024 * unit).is_some(), to > 1024);
        assert!(line.piece_at(1025 * unit).is_none());
    }
    // Behind the first of two edits, there is a pause of 512 units.
    let pause = [(3200, 0), (1600, -1), (3200, 0)];
    assert_eq!(shown(&rows, &pause, Some((1024 * unit, 1600 * unit))), [(0, 1536, 1600)]);
    assert_eq!(shown(&rows, &pause, Some((1024 * unit, 1500 * unit))), [(2, 1024, 1024)]);

    // Sound that lasts for no time is not heard.
    let frame = |duration| Stated { size: 9, duration, shift: 0, sync: true };
    let track = TestTrack { samples: vec![frame(1024), frame(0)], ..sound(0) };
    let movie = open(&progressive(&[TestTrack { edits: Vec::new(), ..track }])).unwrap();
    let line = movie.timeline(0, movie.clock);
    assert_eq!((line.shown().count(), line.span(), line.end()), (1, Some(0..1), movie.clock.ticks(1024, 48000)));
}

#[test]
fn few_runs_describe_a_long_recording() {
    // Two seconds whose samples are single values, played three times.
    let samples = vec![Stated { size: 2, duration: 1, shift: 0, sync: true }; 96_000];
    let track = |edits| TestTrack { samples: samples.clone(), edits, ..sound(0) };
    let whole = open(&progressive(&[track(Vec::new())])).unwrap();
    let line = whole.timeline(0, whole.clock);
    assert_eq!((line.runs().count(), line.shown().count(), line.span()), (3, 96_000, Some(0..96_000)));
    let edits = vec![(96_000, 0, NORMAL), (1000, -1, NORMAL), (48_000, 24_000, NORMAL), (96_000, 0, NORMAL)];
    let parts = open(&progressive(&[track(edits)])).unwrap();
    let line = parts.timeline(0, parts.clock);
    assert_eq!((line.runs().count(), line.shown().count()), (9, 240_000));
    let runs: Vec<(usize, usize)> = line.runs().map(|r| (r.first.sample, r.count)).collect();
    assert_eq!(runs[3..6], [(24_000, 1), (24_001, 47_998), (71_999, 1)]);
    // Samples count for one component, and runs for another.
    assert!(line.repeats_at_most(143_999, |run| run.count).is_err());
    assert!(line.repeats_at_most(144_000, |run| run.count).is_ok());
    assert!(line.repeats_at_most(0, |_| 1).is_ok());
}

#[test]
fn a_picture_that_is_replaced_at_once_is_not_shown() {
    let shown = |rows: &[(u32, i32)]| -> Vec<(usize, i128, i128)> {
        let samples = rows.iter().map(|&(duration, shift)| Stated { size: 9, duration, shift, sync: true }).collect();
        let movie = open(&progressive(&[TestTrack { samples, edits: Vec::new(), ..video(0) }])).unwrap();
        let clock = movie.clock;
        let units = |t| clock.units(t, 15360);
        movie.timeline(0, clock).shown().map(|s| (s.sample, units(s.start), units(s.end))).collect()
    };
    assert_eq!(shown(&[(0, 0), (0, 0), (5, 0), (0, 0), (7, 0)]), [(2, 0, 5), (4, 5, 12)]);
    // The times are 6, 6, 3, 6 and 9: of the samples at 6, the last one stays.
    assert_eq!(shown(&[(1, 6), (1, 5), (1, 1), (1, 3), (1, 5)]), [(2, 3, 6), (3, 6, 9), (4, 9, 10)]);
}

#[test]
fn the_picture_for_a_requested_time() {
    // 30000 / 1001 pictures a second in presentation order 0 2 1 3, shown from
    // 0.1 s on.
    let samples = pictures(8).iter().map(|s| Stated { duration: 1001, shift: s.shift / 512 * 1001, ..*s }).collect();
    let edits = vec![(4800, -1, NORMAL), (48000, 2002, NORMAL)];
    let movie = open(&progressive(&[TestTrack { samples, edits, timescale: 30000, ..video(0) }])).unwrap();
    let line = movie.timeline(0, movie.clock);
    let at = |time: &str| line.picture_at(&crate::decimal::parse_dec(time).unwrap()).unwrap().sample;
    // In front of the first picture, that one.
    assert_eq!([at("0"), at("0.099"), at("0.1"), at("0.13")], [0, 0, 0, 0]);
    // The second one appears at 0.1333666..., and is reported as 0.133367.
    assert_eq!([at("0.133366"), at("0.133367"), at("0.1333662"), at("0.15")], [0, 2, 2, 2]);
    assert_eq!([at("0.166732"), at("0.166733"), at("0.3"), at("999999999999")], [2, 1, 6, 7]);
}

#[test]
fn an_edit_list_that_repeats_too_often_is_noticed() {
    let movie = |edits: usize| {
        let edits = vec![(12800, 1024, NORMAL); edits];
        open(&progressive(&[TestTrack { edits, ..video(8) }])).unwrap()
    };
    // Eight pictures, ten times.
    let ten = movie(10);
    let line = ten.timeline(0, ten.clock);
    assert_eq!(line.shown().count(), 80);
    let repeats = |line: &Timeline, most| line.repeats_at_most(most, |run| run.count).is_ok();
    assert!(!repeats(&line, 71) && repeats(&line, 72) && repeats(&line, usize::MAX / 2));
    assert!(line.check_repeats().is_ok());
    let once = movie(1);
    assert!(repeats(&once.timeline(0, once.clock), 0));
}

#[test]
fn tables_that_contradict_each_other_are_refused() {
    let good = progressive(&[video(8)]);
    let with = |typ: &[u8; 4], offset: usize, value: u32| {
        let mut file = good.clone();
        let at = inside(&file, typ) + offset;
        put(&mut file, at, value);
        code(open(&file))
    };
    assert_eq!(with(b"stts", 8, 2), "invalid_header");
    assert_eq!(with(b"stts", 4, 9), "truncated");
    assert_eq!(with(b"ctts", 8, 2), "invalid_header");
    assert_eq!(with(b"stss", 12, 1), "invalid_header");
    assert_eq!(with(b"stss", 12, 9), "invalid_header");
    assert_eq!(with(b"stsc", 12, 2), "invalid_header");
    assert_eq!(with(b"stsc", 16, 2), "invalid_header");
    assert_eq!(with(b"stsz", 8, 7), "invalid_header");
    assert_eq!(with(b"stsz", 4, 1 << 30), "truncated");
    assert_eq!(with(b"stco", 8, good.len() as u32), "truncated");
    assert_eq!(with(b"mdhd", 12, 0), "invalid_header");
    for typ in [b"stsd", b"stts", b"stsc", b"stsz", b"stco", b"tkhd", b"mdhd", b"hdlr", b"mvhd"] {
        let mut file = good.clone();
        let at = inside(&file, typ) - 4;
        file[at..at + 4].copy_from_slice(b"free");
        assert_eq!(code(open(&file)), "missing_required_box", "{}", text(typ));
    }
    let mut file = good.clone();
    replace(&mut file, b"moov", b"free");
    assert_eq!(code(open(&file)), "missing_required_box");
    assert_eq!(code(open(&[&good[..], &boxed(b"moov", &mvhd())].concat())), "invalid_header");
    assert_eq!(code(open(b"RIFF\x10\0\0\0WAVEfmt \0\0\0\0")), "unsupported_format");
}

#[test]
fn quicktime_states_a_size_of_1_for_a_frame_of_sound() {
    let mut fields = vec![0; 28];
    fields[7] = 1;
    fields[17] = 2;
    fields[19] = 16;
    fields[24..26].copy_from_slice(&48000u16.to_be_bytes());
    let one = Stated { size: 1, duration: 1, shift: 0, sync: true };
    let track = TestTrack { entries: vec![boxed(b"sowt", &fields)], samples: vec![one; 4], ..sound(0) };
    let mut file = progressive(&[track.clone()]);
    // One chunk with all samples, and one size for all.
    let end = file.len();
    file[end - 8..end - 4].copy_from_slice(&1u32.to_be_bytes());
    replace(&mut file, &[&b"stsc"[..], &words(&[0, 1, 1, 1])].concat(), &[&b"stsc"[..], &words(&[0, 1, 1, 4])].concat());
    replace(&mut file, &[&b"stsz"[..], &words(&[0, 0])].concat(), &[&b"stsz"[..], &words(&[0, 1])].concat());
    let at = inside(&file, b"stco");
    // A single chunk.
    put(&mut file, at + 4, 1);
    let mdat = inside(&file, b"mdat");
    // Two channels of 16 bits: 16 bytes, of which the file has only 4.
    assert_eq!(open(&file).unwrap().tracks[0].samples.bytes(0..4), 16);
    let len = file.len() as u32;
    put(&mut file, at + 8, len - 8);
    assert_eq!(code(open(&file)), "truncated");
    put(&mut file, at + 8, mdat as u32);
    assert_eq!(open(&file).unwrap().tracks[0].samples.iter().map(|s| s.size).collect::<Vec<_>>(), [4; 4]);
}

/// A file whose sound is stored in packets of 6 frames and 8 bytes, with
/// `chunks` that hold the given numbers of frames. The tables count frames.
/// There is a sample entry for each of `per_packet`, which states that number
/// of frames; the first one is used.
fn packed(chunks: &[u32], per_packet: &[u32]) -> Vec<u8> {
    let mut fields = vec![0; 44];
    fields[7] = 1;
    fields[9] = 1;
    fields[17] = 2;
    fields[19] = 16;
    fields[24..26].copy_from_slice(&48000u16.to_be_bytes());
    // Frames per packet, bytes per packet of one channel, bytes per frame of
    // all channels, bytes per value.
    let entry = |&frames: &u32| {
        fields[28..].copy_from_slice(&words(&[frames, 4, 8, 2]));
        boxed(b"ms\0\x11", &fields)
    };
    let entries: Vec<u8> = per_packet.iter().flat_map(entry).collect();
    let count: u32 = chunks.iter().sum();
    let start = ftyp().len() as u32 + 8;
    let mut at = start;
    let offsets: Vec<u32> = chunks.iter().map(|n| (at, at += n.div_ceil(per_packet[0]) * 8).0).collect();
    let runs: Vec<u32> = chunks.iter().enumerate().flat_map(|(i, &n)| [i as u32 + 1, n, 1]).collect();
    let table = |typ, rows: &[u32], width| full(typ, 0, 0, &[words(&[rows.len() as u32 / width]), words(rows)].concat());
    let stsd = full(b"stsd", 0, 0, &[words(&[per_packet.len() as u32]), entries].concat());
    let stsz = full(b"stsz", 0, 0, &words(&[1, count]));
    let stbl = [stsd, table(b"stts", &[count, 1], 2), table(b"stsc", &runs, 3), stsz, table(b"stco", &offsets, 1)].concat();
    // The other boxes are those of a track without samples.
    let mut file = progressive(&[sound(0)]);
    let old = inside(&file, b"stbl") - 8;
    let grown = (stbl.len() + 8) as i64 - (file.len() - old) as i64;
    for typ in [b"moov", b"trak", b"mdia", b"minf"] {
        let at = inside(&file, typ) - 8;
        let size = u32_at(&file, at).unwrap() as i64 + grown;
        put(&mut file, at, size as u32);
    }
    file.truncate(old);
    file.extend(boxed(b"stbl", &stbl));
    // The media lies behind `ftyp`.
    let media = vec![7; (at - start) as usize];
    let empty = start as usize - 8;
    [&file[..empty], &boxed(b"mdat", &media), &file[empty + 8..]].concat()
}

#[test]
fn a_packet_of_sound_is_one_sample() {
    // Three chunks. The last packet is used for 4 of its 6 frames.
    let movie = open(&packed(&[12, 6, 10], &[6])).unwrap();
    let samples = &movie.tracks[0].samples;
    assert!(movie.tracks[0].counts_frames);
    assert_eq!((samples.count(), samples.length(), samples.bytes(0..5)), (5, 28, 40));
    assert_eq!(samples.durations().runs(), [(4, 6), (1, 4)]);
    assert_eq!(samples.chunks().iter().map(|c| c.first).collect::<Vec<_>>(), [0, 2, 3]);
    assert_eq!(movie.unreferenced_bytes(), 0);
    // Only the last chunk can end inside a packet.
    assert_eq!(code(open(&packed(&[12, 7, 9], &[6]))), "invalid_header");
    // The entry states one frame per packet, so each frame is a sample.
    let mut single = packed(&[12, 6], &[6]);
    let at = inside(&single, b"ms\0\x11");
    put(&mut single, at + 28, 1);
    put(&mut single, at + 36, 1);
    let movie = open(&single).unwrap();
    assert_eq!((movie.tracks[0].samples.count(), movie.tracks[0].counts_frames), (18, false));
    // A file that is too short for the packets.
    put(&mut single, at + 28, 6);
    put(&mut single, at + 36, 1 << 20);
    assert_eq!(code(open(&single)), "truncated");
    // Such samples are not copied.
    let refused = crate::mux::check_input(&open(&packed(&[12], &[6])).unwrap(), None, |_, _| true).unwrap_err();
    assert_eq!(refused.code, "unsupported_combination");
    // Entries for which the tables would mean different things.
    assert!(open(&packed(&[12], &[6, 6])).is_ok());
    assert_eq!(code(open(&packed(&[12], &[6, 5]))), "unsupported_format");
}

#[test]
fn packets_can_have_more_frames_than_bytes() {
    // 64 frames in 8 bytes, as ADPCM has them. The tables count frames, which are more than
    // the whole file has bytes.
    let mut file = packed(&[6400], &[64]);
    assert!(file.len() < 6400);
    let movie = open(&file).unwrap();
    assert_eq!((movie.tracks[0].samples.count(), movie.tracks[0].samples.length()), (100, 6400));
    // So many frames are in no file of this size.
    let at = inside(&file, b"stsz") + 8;
    put(&mut file, at, 1 << 30);
    assert!(open(&file).is_err());
}

#[test]
fn bytes_that_belong_to_no_sample_are_counted() {
    let track = sound(6);
    let mut file = progressive(&[track.clone()]);
    let at = inside(&file, b"stco");
    // The second sample lies where the first one does.
    let first = u32_at(&file, at + 8).unwrap();
    put(&mut file, at + 12, first);
    assert_eq!(open(&file).unwrap().unreferenced_bytes(), track.samples[1].size as u64 - 1);
}

#[test]
fn runs_are_compared_and_copied_in_parts() {
    let runs = |values: &[u32]| {
        let mut runs = Runs::default();
        values.iter().for_each(|&v| runs.push(1, v));
        runs
    };
    let (a, b) = (runs(&[1, 1, 1, 2, 2, 3]), runs(&[9, 1, 1, 2, 2, 4]));
    assert_eq!(a.runs(), [(3, 1), (2, 2), (1, 3)]);
    assert_eq!(a.difference(1, &b, 1, 4, |x, y| x == y), None);
    assert_eq!(a.difference(1, &b, 1, 5, |x, y| x == y), Some(4));
    assert_eq!(a.difference(3, &b, 3, 9, |x, y| x == y), Some(2));
    // Behind the end of one of them.
    assert_eq!(a.difference(4, &a, 4, 3, |x, y| x == y), Some(2));
    let mut c = runs(&[1]);
    c.append(&a, &(2..5));
    assert_eq!(c.runs(), [(2, 1), (2, 2)]);
    assert_eq!((a.sum(1..5), a.sum(0..0), a.count()), (6, 0, 6));
}

#[test]
fn sync_points_and_batches() {
    let movie = open(&progressive(&[video(10)])).unwrap();
    let samples = &movie.tracks[0].samples;
    let sync = samples.sync_points();
    assert_eq!([0, 3, 4, 7, 9].map(|i| sync.before(i)), [Some(0), Some(0), Some(4), Some(4), Some(8)]);
    assert!(sync.contains(8) && !sync.contains(9));
    // At most 1100 units: two pictures of 512.
    let batches = samples.split(1..8, 1100);
    assert_eq!(batches.iter().map(|b| b.samples.clone()).collect::<Vec<_>>(), [1..3, 3..5, 5..7, 7..8]);
    assert_eq!(batches[0].bytes, 41 + 42);
}

/// Samples of random sizes in chunks, some of which follow the preceding one
/// without a gap.
fn scattered(random: &mut Random) -> Samples {
    let (mut samples, mut offset) = (Samples::default(), 0);
    for _ in 0..random.below(8) {
        offset += random.one_of(&[0, 0, 5]);
        samples.chunks.push(Chunk { offset, first: samples.count, entry: 0 });
        for _ in 0..1 + random.below(4) {
            let (count, size) = (1 + random.below(3) as u32, random.one_of(&[0, 1, 4, 4, 30]));
            samples.size.push(count, size);
            samples.count += count as usize;
            offset += count as u64 * size as u64;
        }
    }
    let count = samples.count as u32;
    samples.duration.push(count, 1);
    samples.shift.push(count, 0);
    samples.sync.push(count, true);
    samples.depends.push(count, 0);
    samples
}

#[test]
fn samples_next_to_each_other_are_taken_at_once() {
    let mut random = Random(7);
    for _ in 0..20_000 {
        let samples = scattered(&mut random);
        let from = random.below(samples.count as u64 + 1) as usize;
        let range = from..from + random.below((samples.count - from) as u64 + 1) as usize;
        let (limit, most) = (random.one_of(&[1, 4, 9, 40, 1000]), random.one_of(&[1, 2, 5, 1000]));
        let (mut places, mut rest) = (samples.places(range.clone()), samples.range(range).peekable());
        // One sample after the other.
        while let Some(first) = rest.next() {
            let mut row = Row { offset: first.offset, count: 1, bytes: first.size as u64 };
            let fits = |row: &Row, s: &Sample| {
                let fits = s.size == 0 || row.bytes + s.size as u64 <= limit;
                row.count < most && s.offset == row.offset + row.bytes && fits
            };
            while let Some(next) = rest.next_if(|s| fits(&row, s)) {
                row = Row { count: row.count + 1, bytes: row.bytes + next.size as u64, ..row };
            }
            assert!(places.sizes().next() == Some(first.size));
            assert_eq!(places.next_row(limit, most), Some(row));
        }
        assert_eq!(places.next_row(limit, most), None);
    }
}

#[test]
fn clocks_count_all_timescales_exactly() {
    let clock = Clock::new([44100, 15360, 1000]);
    assert_eq!(clock.rate, 56448000);
    assert_eq!(clock.units(clock.ticks(12345, 44100), 44100), 12345);
    assert!(clock.is_whole(clock.ticks(7, 15360), 15360) && !clock.is_whole(clock.ticks(7, 15360), 1000));
    assert_eq!((clock.units_up(1, 1000), clock.units(1, 1000), clock.units(28224, 1000)), (1, 0, 1));
    assert_eq!(clock.from_seconds(1.1), clock.rate * 11 / 10);
    assert_eq!(clock.from_seconds(1e300), LONGEST * clock.rate);
    // The longest time, and a timescale that the clock does not divide.
    let fine = Clock::new([2147483647, 2147483629]);
    let (longest, other) = (LONGEST * fine.rate, 4294967291);
    assert!(fine.rate > 1 << 61);
    assert_eq!((fine.units(longest, other), fine.units(-longest, other)), (LONGEST * other as i128, -LONGEST * other as i128));
    assert_eq!((fine.units_up(longest, other), fine.units_up(longest - 1, other)), (LONGEST * other as i128, LONGEST * other as i128));
    let (late, tick) = (LONGEST * clock.rate + 1, (2 * fine.rate + clock.rate) / (2 * clock.rate));
    assert_eq!(fine.convert(late, clock), longest + tick);
    // Timescales whose common multiple is too large.
    let coarse = Clock::new([4294967291, 4294967279, 4294967231]);
    assert_eq!(coarse.rate, 1_000_000_000_000);
    assert_eq!(coarse.units(coarse.ticks(5_000_000_000, 4294967291), 4294967291), 5_000_000_000);
}

/// All small numbers. Larger ones take the same steps.
#[test]
fn a_converted_time_is_the_nearest_one() {
    for (from, to) in (1..=24).flat_map(|from| (0..=24).map(move |to| (from, to))) {
        for time in -100..=100 {
            let apart = 2 * (rescale(time, from, to) * from - time * to);
            assert!(-from < apart && apart <= from, "{time} {from} {to}");
            if to > 0 {
                let apart = Clock { rate: from }.units_up(time, to as u32) * from - time * to;
                assert!(0 <= apart && apart < from, "{time} {from} {to}");
            }
        }
    }
}

/// No damage may lead to a panic, an endless loop or an enormous allocation.
#[test]
fn damaged_files_give_a_result_or_an_error() {
    let (fragments, ..) = fragmented("the fragment");
    for good in [progressive(&[video(4), sound(3)]), fragments] {
        let file = TestFile::new(&good);
        for at in 0..good.len() {
            for value in [0, 1, 0x7F, 0xFF] {
                let mut bad = good.clone();
                bad[at] = value;
                std::fs::write(&file, &bad).unwrap();
                if let Ok(movie) = Movie::open(file.path()) {
                    for i in 0..movie.tracks.len() {
                        let line = movie.timeline(i, movie.clock);
                        assert!(line.shown().count() <= 1 << 16);
                        (line.span(), line.last());
                    }
                    movie.unreferenced_bytes();
                }
            }
        }
    }
}
