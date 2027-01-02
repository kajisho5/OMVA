use super::*;
use crate::aac::tests::{frame, MONO_44};
use crate::flac::tests::{stated, still};
use crate::mp3::tests as layer3;
use crate::test_files::*;

/// A track with `count` frames for 44.1 kHz and one channel that all sound
/// different.
fn track(count: usize) -> TestTrack {
    let units: Vec<Vec<u8>> = (0..count).map(frame).collect();
    let samples = units.iter().map(|unit| Stated { size: unit.len() as u32, duration: 1024, shift: 0, sync: true });
    TestTrack { entries: vec![aac(MONO_44, 0)], timescale: 44100, samples: samples.collect(), units, ..sound(0) }
}

/// The same with these durations. The rest of the frames has the last one.
fn lasting(count: usize, durations: &[u32]) -> TestTrack {
    let mut track = track(count);
    for (i, sample) in track.samples.iter_mut().enumerate() {
        sample.duration = durations[i.min(durations.len() - 1)];
    }
    track
}

/// Parts of the media with their times: length in units of the movie timescale,
/// and start in units of the media timescale.
fn edited(track: TestTrack, edits: &[(u32, i32)]) -> TestTrack {
    TestTrack { edits: edits.iter().map(|&(length, start)| (length, start, NORMAL)).collect(), ..track }
}

/// A file with this track and movie timescale.
fn movie(timescale: u32, track: &TestTrack) -> Vec<u8> {
    let mut file = progressive(&[track.clone()]);
    let at = inside(&file, b"mvhd") + 12;
    put(&mut file, at, timescale);
    file
}

/// The sound of all frames of a track, one behind the other.
fn all(track: &TestTrack) -> Vec<f32> {
    let mut decoder = aac::Decoder::new(aac::Config::parse(&MONO_44).unwrap());
    let mut out = vec![Vec::new()];
    track.units.iter().for_each(|unit| decoder.decode(unit, &mut out).unwrap());
    out.remove(0)
}

/// What a file gives, with the samples of its first channel.
fn heard(file: &[u8]) -> R<(Sound, Vec<f32>)> {
    let file = TestFile::new(file);
    let sound = Sound::open(file.path(), 1)?;
    let mut samples = Vec::new();
    let decoded = sound.decode(|block| {
        assert!(block.len() == sound.channels && block.iter().all(|channel| channel.len() == block[0].len()));
        samples.extend(&block[0]);
        Ok(())
    })?;
    assert_eq!((decoded.frames, samples.len() as u64), (sound.needed, sound.samples));
    Ok((sound, samples))
}

/// The code of the error, or nothing. The samples are not kept, since a file
/// that should be refused can state a day of silence.
fn code(file: &[u8]) -> String {
    let file = TestFile::new(file);
    let decoded = Sound::open(file.path(), 1).and_then(|sound| sound.decode(|_| Ok(())));
    decoded.err().map(|error| error.code).unwrap_or_default()
}

#[test]
fn a_file_plays_what_its_times_leave() {
    let full = 45 * 1024;
    let all = all(&track(45));
    // Timescale of the movie, duration of the last frame, edits, and the parts.
    let plays = |movie_timescale: u32, last: u32, edits: &[(u32, i32)], parts: &[Range<usize>]| {
        let mut track = edited(track(45), edits);
        track.samples[44].duration = last;
        let (sound, samples) = heard(&movie(movie_timescale, &track)).unwrap();
        let expected: Vec<f32> = parts.iter().flat_map(|part| &all[part.clone()]).copied().collect();
        assert!(samples == expected, "{movie_timescale} {last} {edits:?}: {} samples, not {}", samples.len(), expected.len());
        assert_eq!(sound.priming, parts[0].start as u64);
        assert_eq!(sound.trailing, (full - parts[parts.len() - 1].end) as u64);
        assert!((sound.duration - samples.len() as f64 / 44100.0).abs() < sound.tolerance);
        assert_eq!((sound.silence, sound.start_time), (0, 0.0));
    };
    // Without an edit list, only the last frame can be shorter. A duration that
    // is too long, or 0, says nothing about it.
    plays(1000, 172, &[], &[0..44 * 1024 + 172]);
    plays(1000, 1023, &[], &[0..full - 1]);
    plays(1000, 1, &[], &[0..44 * 1024 + 1]);
    for last in [1024, 2000, 5000, 0] {
        plays(1000, last, &[], &[0..full]);
    }
    // One second, as ffmpeg 9.1 and ffmpeg 6.1.1 write it.
    plays(44100, 1024, &[(44100, 1024)], &[1024..45124]);
    plays(1000, 68, &[(1000, 1024)], &[1024..45124]);
    // Rounded to the nearest sample: 500.5 ms are 22072.05 samples, and 301
    // units of 1/600 s are 22123.5.
    plays(2000, 1024, &[(1001, 1024)], &[1024..1024 + 22072]);
    plays(600, 1024, &[(301, 1024)], &[1024..1024 + 22124]);
    // To the end of the media, beyond it, and without a length.
    for length in [45056, 99999, 0] {
        plays(44100, 1024, &[(length, 1024)], &[1024..full]);
    }
    // Two parts, the later one first, and the same one twice.
    plays(44100, 1024, &[(5000, 30000), (10000, 5000)], &[30000..35000, 5000..15000]);
    plays(44100, 1024, &[(20000, 1024), (20000, 1024), (20000, 1024)], &[1024..21024, 1024..21024, 1024..21024]);
    // Parts that follow each other in the media.
    plays(44100, 1024, &[(10000, 1024), (20000, 11024)], &[1024..31024]);

    // How exactly the file states the length: to a frame, a unit of each
    // timescale, and a five-hundredth of the length.
    let (sound, _) = heard(&movie(1000, &edited(track(45), &[(1000, 1024)]))).unwrap();
    assert!((sound.tolerance - (1025.0 / 44100.0 + 0.001 + 0.002)).abs() < 1e-9, "{}", sound.tolerance);
}

/// 2,112 samples of the encoder, 9,000 of the recording, and 152 behind it.
#[test]
fn what_an_encoder_adds_is_no_sound_if_the_file_states_it() {
    let source = track(11);
    let all = all(&source);
    let mut stated = movie(44100, &source);
    insert(&mut stated, &[b"moov"], &metadata(&[smpb(2112, 152, 9000)]));
    let (sound, samples) = heard(&stated).unwrap();
    assert!(samples == all[2112..11112]);
    assert_eq!((sound.priming, sound.trailing, sound.trim_source), (2112, 152, "itunsmpb"));
    assert_eq!((sound.duration, sound.start_time, sound.drift), (9000.0 / 44100.0, 0.0, 0.0));
    // Less than a unit of the movie timescale behind the recording, and an
    // edit that ends less than a unit in front of its end.
    for edits in [&[][..], &[(153, 0)], &[(123, 0)]] {
        let mut stated = movie(600, &edited(source.clone(), edits));
        insert(&mut stated, &[b"moov"], &metadata(&[smpb(2112, 52, 9100)]));
        let (sound, samples) = heard(&stated).unwrap();
        assert!(samples == all[2112..11212], "{edits:?}");
        assert_eq!(sound.trailing, 52);
    }

    // Nothing is left out that the file does not state.
    let (sound, samples) = heard(&movie(44100, &source)).unwrap();
    assert!(samples == all);
    assert_eq!((sound.priming, sound.trailing, sound.trim_source), (0, 0, "none"));
    let (sound, samples) = heard(&movie(44100, &edited(source.clone(), &[(9000, 2112)]))).unwrap();
    assert!(samples == all[2112..11112]);
    assert_eq!((sound.priming, sound.trailing, sound.trim_source), (2112, 152, "edit_list"));
}

#[test]
fn an_offset_of_all_frames_moves_the_media() {
    let mut durations = vec![1024; 40];
    durations[20] += 3000;
    let source = lasting(40, &durations);
    let shifted = |edits: &[(u32, i32)]| {
        let mut track = edited(source.clone(), edits);
        track.samples.iter_mut().for_each(|sample| sample.shift = 1700);
        heard(&movie(44100, &track)).unwrap()
    };
    let expected = heard(&movie(44100, &source)).unwrap();
    let (sound, samples) = shifted(&[(0, 1700)]);
    assert!(samples == expected.1);
    assert_eq!((sound.silence, sound.priming, sound.trailing, sound.drift), (3000, 0, 0, 0.0));
    let (sound, samples) = shifted(&[(30000, 1700 + 1024)]);
    assert!(samples == expected.1[1024..31024]);
    assert_eq!((sound.silence, sound.priming, sound.trailing), (3000, 1024, 43 * 1024 - 72 - 31024));
}

#[test]
fn an_end_that_the_movie_timescale_cannot_state_is_the_end_of_the_media() {
    // Behind 1024 samples: 54444, or 1234.56 units of 1/1000 s.
    let samples = |length: u32| {
        let mut track = edited(track(55), &[(length, 1024)]);
        track.samples[54].duration = 172;
        heard(&movie(1000, &track)).unwrap().0.samples
    };
    assert_eq!([1234, 1235, 1236].map(samples), [54444; 3]);
    // More than one unit earlier: 54375.3 samples.
    assert_eq!(samples(1233), 54375);
    // The next part ends the first one: 232 of 232.2 units are 10231.2 samples.
    let parts = edited(track(10), &[(232, 0), (100, 1024)]);
    let (sound, samples) = heard(&movie(1000, &parts)).unwrap();
    let all = all(&parts);
    assert!(samples == [&all[..10231], &all[1024..1024 + 4410]].concat());
    assert!(sound.drift < 1.0 / 44100.0);
}

#[test]
fn times_in_other_units_are_rounded_to_samples() {
    // A frame lasts 23.2 units of 1/1000 s. A last one of 23 units is not
    // shorter, one of 22 units is.
    let last = |last: u32| {
        let mut track = TestTrack { timescale: 1000, ..lasting(45, &[23]) };
        track.samples[44].duration = last;
        heard(&movie(1000, &track)).unwrap().0.samples
    };
    assert_eq!((last(23), last(22)), (45 * 1024, 44 * 1024 + 970));
    // 2090 units of 1/90000 s are 1024.1 samples, and 1/44.1 of a second behind
    // the start of the second frame is the start of the third one at the most.
    let start = |timescale: u32, durations: &[u32], start: i32| {
        let track = TestTrack { timescale, ..edited(lasting(45, durations), &[(0, start)]) };
        let (sound, samples) = heard(&movie(1000, &track)).unwrap();
        assert_eq!(samples, all(&track)[sound.priming as usize..]);
        sound.priming
    };
    assert_eq!(start(90000, &[2090], 2090), 1024);
    assert_eq!(start(90000, &[2090], 2095), 1026);
    assert_eq!(start(90000, &[2090], 2500), 1225);
    assert_eq!(start(1000, &[23], 23), 1024);
    assert_eq!(start(1000, &[24], 24), 1024);
    assert_eq!(start(1000, &[24, 23], 23), 1014);
}

#[test]
fn sound_that_begins_late_has_a_start_time() {
    let count = 40 * 1024;
    let late = edited(track(41), &[(4800, -1), (count, 1024)]);
    let (sound, samples) = heard(&movie(48000, &late)).unwrap();
    assert_eq!((sound.start_time, sound.silence, sound.priming), (0.1, 0, 1024));
    assert!((sound.duration - sound.samples as f64 / 44100.0).abs() < sound.tolerance);
    assert_eq!(samples, all(&late)[1024..1024 + sound.samples as usize]);
    // A part that is too short for a sample plays nothing.
    let nothing_first = edited(track(41), &[(5, 0), (1_000_000, -1), (100_000, 1024)]);
    let (sound, samples) = heard(&movie(1_000_000, &nothing_first)).unwrap();
    assert_eq!((sound.start_time, sound.silence, samples.len()), (1.000005, 0, 4410));
    // The first fragment of a live recording can have any time. The file begins
    // with it.
    let (sound, samples) = heard(&fragmented(&track(12), 5, 4410)).unwrap();
    assert_eq!((sound.start_time, samples == all(&track(12))), (0.0, true));
}

#[test]
fn a_pause_between_two_parts_is_silence() {
    let source = edited(track(60), &[(10000, 1024), (44100, -1), (20000, 21024), (300, -1), (500, 1024)]);
    let (sound, samples) = heard(&movie(44100, &source)).unwrap();
    let all = all(&source);
    let expected = [&all[1024..11024], &[0.0; 44100], &all[21024..41024], &[0.0; 300], &all[1024..1524]].concat();
    assert!(samples == expected);
    assert_eq!((sound.silence, sound.drift, sound.start_time), (44400, 0.0, 0.0));
    assert!((sound.duration - expected.len() as f64 / 44100.0).abs() < 1e-9);
    // Frame 0 is decoded for the first part, frame 19 for the second one.
    assert_eq!(sound.needed, (0..11).len() as u64 + (19..41).len() as u64 + (0..2).len() as u64);

    // Many of them, all rounded, do not add up to an error.
    let edits: Vec<_> = (0..400).flat_map(|i| [(7, i * 20), (5, -1)]).collect();
    let (sound, _) = heard(&movie(1000, &edited(track(60), &edits))).unwrap();
    assert!(sound.drift < 1.0 / 44100.0, "{}", sound.drift);
    assert_eq!(sound.samples, (4795.0f64 * 44.1).round() as u64);
}

#[test]
fn a_pause_in_the_media_is_silence() {
    let durations: Vec<u32> = (0..200).map(|i| match i { 50 => 1024 + 44100, 53 => 1024 + 768, 120 => 1791, _ => 1024 }).collect();
    let source = lasting(200, &durations);
    let all = all(&source);
    let (sound, samples) = heard(&movie(44100, &source)).unwrap();
    // 767 samples are no pause: they are the drift of the frames behind.
    let (first, second) = (51 * 1024, 54 * 1024);
    let expected = [&all[..first], &[0.0; 44100], &all[first..second], &[0.0; 768], &all[second..]].concat();
    assert!(samples == expected, "{}", samples.len());
    assert_eq!((sound.silence, sound.needed, sound.trailing), (44868, 200, 0));
    assert_eq!((sound.drift * 44100.0).round(), 767.0);

    // Parts that begin or end in the pause, and one that lies inside it.
    let part = |start: usize, length: usize| {
        let (sound, samples) = heard(&movie(44100, &edited(source.clone(), &[(length as u32, start as i32)]))).unwrap();
        assert!(samples == expected[start..start + length], "{start} {length}");
        (sound.silence, sound.needed)
    };
    assert_eq!(part(first - 1000, 2000), (1000, 2));
    assert_eq!(part(first + 100, 10000), (10000, 0));
    assert_eq!(part(first + 44000, 1000), (100, 2));
    assert_eq!(part(first - 1024, 44100 + 2048), (44100, 3));

    // The gaps of these tracks: in front of the last frame, one of 800.6
    // samples, one in front of which most frames are as late as those behind
    // it, and one that the clock of the frames has made up for.
    let gaps = |count: usize, timescale: u32, duration: &dyn Fn(usize) -> u32| {
        let durations: Vec<u32> = (0..count).map(duration).collect();
        let track = TestTrack { timescale, ..lasting(count, &durations) };
        let file = TestFile::new(&movie(44100, &track));
        Sound::open(file.path(), 1).unwrap().silence
    };
    assert_eq!(gaps(30, 44100, &|i| if i == 28 { 5000 } else { 1024 }), 3976);
    assert_eq!(gaps(30, 441_000, &|i| if i == 10 { 18246 } else { 10240 }), 801);
    let late = |i: usize| match i { 0..=198 => 1030, 199 => 130, 200 => 1924, _ => 1024 };
    assert_eq!(gaps(400, 44100, &late), 0);
    let early = |i: usize| match i { 100 => 2024, 1300 => 2124, 300..=1299 => 1022, _ => 1024 };
    assert_eq!(gaps(1500, 44100, &early), 1000);
}

/// What the last frame lacks if it lasts so many samples.
fn short(duration: u32) -> usize {
    1024usize.saturating_sub(duration as usize)
}

#[test]
fn a_pause_ends_at_the_time_that_the_file_states() {
    // The clock of the file is a thousandth slower or faster than the sound. A
    // second is missing in the middle.
    for each in [1025u32, 1023] {
        let durations: Vec<u32> = (0..400).map(|i| if i == 199 { each + 44100 } else { each }).collect();
        let source = lasting(400, &durations);
        let (sound, samples) = heard(&movie(44100, &source)).unwrap();
        let begins = 200 * each as usize + 44100;
        let pause = &samples[200 * 1024..begins - if each < 1024 { 127 } else { 0 }];
        assert!(pause.iter().all(|sample| *sample == 0.0));
        assert_eq!(sound.silence, pause.len() as u64);
        assert!(samples[200 * 1024 + pause.len()..] == all(&source)[200 * 1024..400 * 1024 - short(each)]);
        assert_eq!((sound.drift * 44100.0).round(), 199.0);
    }
}

#[test]
fn a_frame_that_only_comes_late_is_no_pause() {
    // Thirty frames come together behind a gap, as from a network.
    let mut durations = vec![1024; 300];
    durations[100] = 1024 * 31;
    durations[101..131].fill(0);
    let source = lasting(300, &durations);
    let (sound, samples) = heard(&movie(44100, &source)).unwrap();
    assert!(samples == all(&source));
    assert_eq!((sound.silence, (sound.drift * 44100.0).round()), (0, 30.0 * 1024.0));
    sound.check_times().unwrap();
    // Frames that come in twos, frames that come up to 40 ms late, and frames
    // that come more slowly at first and catch up.
    let late = |i: u32| i * 1024 + i * 7919 % 1764;
    let arrived: Vec<u32> = (0..300).map(|i| late(i + 1) - late(i)).collect();
    for durations in [[0, 2048].repeat(150), arrived, [[1060; 150], [988; 150]].concat()] {
        let source = lasting(300, &durations);
        let (sound, samples) = heard(&movie(44100, &source)).unwrap();
        assert!(samples == all(&source)[..samples.len()] && samples.len() > 299 * 1024);
        assert!(sound.silence == 0 && sound.drift > 0.02);
        sound.check_times().unwrap();
    }
}

#[test]
fn a_wrong_rate_is_refused() {
    // The rate of the times is not that of the sound: 48 kHz, 40 kHz, and
    // twice as much. In the first two, the times are rounded to milliseconds.
    let rounded = |rate: u32| (0..50u32).map(move |i| (i + 1) * 1024000 / rate - i * 1024000 / rate).collect::<Vec<_>>();
    for (timescale, durations) in [(1000, rounded(48000)), (1000, rounded(40000)), (44100, vec![2048])] {
        let source = TestTrack { timescale, ..lasting(50, &durations) };
        let (sound, samples) = heard(&movie(44100, &source)).unwrap();
        assert!(samples == all(&source)[..samples.len()] && samples.len() > 49 * 1024);
        assert_eq!(sound.silence, 0);
        assert_eq!(sound.check_times().unwrap_err().code, "mismatch");
    }
    // One frame that is played for a second.
    let (sound, _) = heard(&movie(44100, &edited(lasting(1, &[44100]), &[(44100, 0)]))).unwrap();
    assert_eq!((sound.samples, sound.drift), (1024, 0.0));
    sound.check_times().unwrap();
    let (sound, _) = heard(&movie(44100, &edited(lasting(2, &[44100]), &[(30000, 0)]))).unwrap();
    assert_eq!((sound.samples, sound.drift), (1024, 0.0));
    assert_eq!(sound.check_times().unwrap_err().code, "mismatch");
}

#[test]
fn a_clock_that_drifts_loses_no_sound() {
    for each in [1023, 1025] {
        let source = lasting(400, &[each]);
        let end = 400 * each;
        // Without edits, to the end of the media, and beyond it.
        for edits in [vec![], vec![(end, 0)], vec![(end + 1, 0)], vec![(0, 0)]] {
            let (sound, samples) = heard(&movie(44100, &edited(source.clone(), &edits))).unwrap();
            assert!(samples == all(&source)[..400 * 1024 - short(each)], "{each} {edits:?}: {}", samples.len());
            assert_eq!((sound.drift * 44100.0).round(), 399.0);
            assert!(sound.drift < sound.tolerance);
        }
    }
    // Parts that follow each other do so in the output, and the distance is
    // that of every part, even if no frame begins in it.
    let source = lasting(400, &[1025]);
    let parts = edited(source.clone(), &[(200 * 1025, 0), (200 * 1025, 200 * 1025)]);
    let (sound, samples) = heard(&movie(44100, &parts)).unwrap();
    assert!(samples == all(&source));
    assert_eq!((sound.silence, (sound.drift * 44100.0).round()), (0, 399.0));
    let parts = edited(source, &[(100 * 1025, 0), (300, 50 * 1025 + 200)]);
    let (sound, _) = heard(&movie(44100, &parts)).unwrap();
    assert_eq!((sound.silence, (sound.drift * 44100.0).round()), (0, 100.0));
    // Times in milliseconds do not drift.
    let durations: Vec<u32> = (0..400u32).map(|i| (i + 1) * 1024 * 10 / 441 - i * 1024 * 10 / 441).collect();
    let source = TestTrack { timescale: 1000, ..lasting(400, &durations) };
    let (sound, samples) = heard(&movie(1000, &source)).unwrap();
    assert!(samples == all(&source));
    assert!(sound.drift <= 0.001, "{}", sound.drift);
}

/// The frames of a track in fragments of `each` frames. The first one is
/// decoded at `time`.
fn fragmented(track: &TestTrack, each: usize, mut time: u32) -> Vec<u8> {
    let mut file = initialization(&[TestTrack { samples: Vec::new(), ..track.clone() }], &[[1, 1024, 0, 0x0200_0000]]);
    for (i, stated) in track.samples.chunks(each).enumerate() {
        let rows: Vec<u8> = stated.iter().flat_map(|sample| words(&[sample.duration, sample.size])).collect();
        file.extend(moof(|size| {
            let header = full(b"tfhd", 0, 0x2_0000, &words(&[1]));
            let run = full(b"trun", 0, 0x301, &[words(&[stated.len() as u32, size + 8]), rows.clone()].concat());
            vec![boxed(b"traf", &[header, full(b"tfdt", 0, 0, &words(&[time])), run].concat())]
        }));
        file.extend(boxed(b"mdat", &track.units[i * each..][..stated.len()].concat()));
        time += stated.iter().map(|sample| sample.duration).sum::<u32>();
    }
    file
}

#[test]
fn fragments_sound_like_the_file_they_come_from() {
    let mut durations = vec![1024; 30];
    durations[12] += 5000;
    let source = edited(lasting(30, &durations), &[(20000, 1024), (100, -1), (0, 3000)]);
    let expected = heard(&movie(48000, &source)).unwrap();
    for each in [1, 7, 30] {
        let (sound, samples) = heard(&fragmented(&source, each, 0)).unwrap();
        assert!(samples == expected.1, "{each}");
        assert_eq!((sound.silence, sound.duration), (expected.0.silence, expected.0.duration));
    }
}

#[test]
fn what_cannot_be_presented_is_refused() {
    let speed = TestTrack { edits: vec![(20000, 1024, 2 * NORMAL)], ..track(45) };
    assert_eq!(code(&movie(44100, &speed)), "unsupported_edit_list");
    // The speed of a pause has no meaning.
    let pause = TestTrack { edits: vec![(8000, -1, 0), (20000, 0, NORMAL)], ..track(45) };
    assert_eq!(code(&movie(44100, &pause)), "");
    // More than a day of silence behind the first part.
    let pause = |hours: u32| code(&movie(1, &edited(track(45), &[(1, 0), (hours * 3600, -1), (1, 0)])));
    assert_eq!((pause(1), pause(25)), (String::new(), "unsupported_edit_list".to_string()));
    let most = |samples: u32| {
        let edits = [(1024, 0), (24 * 3600 * 44100 + samples, -1), (1024, 1024)];
        let file = TestFile::new(&movie(44100, &edited(track(3), &edits)));
        Sound::open(file.path(), 1).map(|sound| sound.samples).map_err(|e| e.code)
    };
    assert_eq!(most(1024), Ok(24 * 3600 * 44100 + 3 * 1024));
    assert_eq!(most(1025), Err("unsupported_edit_list".to_string()));

    // Nothing to play: no frames, a part behind the media, and only a pause.
    assert_eq!(code(&movie(44100, &track(0))), "no_samples");
    assert_eq!(code(&movie(44100, &edited(track(45), &[(1000, 90000)]))), "no_samples");
    assert_eq!(code(&movie(44100, &edited(track(45), &[(1000, -1)]))), "no_samples");

    let mut shifted = track(45);
    shifted.samples.iter_mut().for_each(|sample| sample.shift = 1024);
    assert_eq!(code(&movie(44100, &shifted)), "");
    shifted.samples[7].shift = 0;
    assert_eq!(code(&movie(44100, &shifted)), "unsupported_format");
}

#[test]
fn the_sample_entries_state_the_coding() {
    let coded = |entries: Vec<Vec<u8>>, second_from| code(&movie(44100, &TestTrack { entries, second_from, ..track(9) }));
    let entry = || aac(MONO_44, 0);
    assert_eq!(coded(vec![entry(), aac(MONO_44, 96000)], 4), "");
    // 48 kHz with two channels from the fifth frame on, or nowhere.
    assert_eq!(coded(vec![entry(), mp4a(0)], 4), "unsupported_format");
    assert_eq!(coded(vec![entry(), mp4a(0)], usize::MAX), "");
    // An object type for MP3, no configuration, and another codec.
    let mut other = entry();
    let at = inside(&other, b"esds");
    assert_eq!((other[at + 11], other[at + 24..at + 28].to_vec()), (0x40, vec![5, 2, 0x12, 0x08]));
    other[at + 11] = 0x6B;
    assert_eq!(coded(vec![other], usize::MAX), "unsupported_codec");
    let mut without = entry();
    without[at + 24] = 6;
    assert_eq!(coded(vec![without], usize::MAX), "missing_required_box");
    let mut other = entry();
    other[4..8].copy_from_slice(b"Opus");
    assert_eq!(coded(vec![other], usize::MAX), "unsupported_codec");
}

#[test]
fn the_tracks_with_sound_are_counted() {
    let file = TestFile::new(&progressive(&[video(8), track(9), video(4), track(12)]));
    let open = |track| Sound::open(file.path(), track);
    let of = |sound: Sound| (sound.audio_tracks, sound.track, sound.stream_index, sound.frames);
    assert_eq!(of(open(1).unwrap()), (2, 1, 1, 9));
    assert_eq!(of(open(2).unwrap()), (2, 2, 3, 12));
    for track in [0, 3, usize::MAX] {
        assert_eq!(open(track).err().unwrap().code, "track_out_of_range");
    }
    assert_eq!(code(&progressive(&[video(8)])), "no_audio_track");
}

#[test]
fn a_damaged_frame_is_named() {
    let mut source = edited(track(200), &[(4410, -1), (0, 1024)]);
    source.units[130][0] = 0xFF;
    let file = movie(44100, &source);
    let error = heard(&file).err().unwrap();
    assert_eq!(error.category, "corrupt_file");
    let front: usize = source.units[..130].iter().map(Vec::len).sum();
    let position = inside(&file, b"mdat") + front;
    let time = 0.1 + 129.0 * 1024.0 / 44100.0;
    assert_eq!(error.details.unwrap(), format!("{{\"frame\":130,\"time\":{time:.6},\"position\":{position}}}"));
    assert!(error.message.starts_with("frame 130 at 3.095 s: "), "{}", error.message);
}

#[test]
fn long_sound_is_handed_on_in_blocks() {
    let source = edited(track(169), &[(1024 * 169, 0), (400000, -1), (1024 * 169, 0)]);
    let file = TestFile::new(&movie(44100, &source));
    let sound = Sound::open(file.path(), 1).unwrap();
    let (mut blocks, mut samples) = (Vec::new(), Vec::<f32>::new());
    let received = sound.decode(|block| {
        blocks.push(block[0].len());
        samples.extend(&block[0]);
        Ok(())
    });
    received.unwrap();
    assert_eq!(blocks.iter().sum::<usize>(), 2 * 169 * 1024 + 400000);
    // The second part begins anew.
    assert!(samples[..169 * 1024] == samples[169 * 1024 + 400000..]);
    assert!(blocks.len() > 8 && blocks.iter().all(|length| (1..=2 * BLOCK).contains(length)));
    // What receives the blocks can stop.
    let mut count = 0;
    let stopped = sound.decode(|_| {
        count += 1;
        Err(corrupt("write_failed", "no space"))
    });
    assert_eq!((stopped.unwrap_err().code.as_str(), count), ("write_failed", 1));
}

#[test]
fn samples_are_rounded_to_the_nearest_integer() {
    let halves = [0.5, 1.5, -0.5, -2.5].map(|x| quantized(x / 32767.0));
    assert_eq!(halves, [1, 2, -1, -3]);
    let least = [0.49, -0.49, 0.0].map(|x: f32| quantized(x / 32767.0));
    assert_eq!(least, [0; 3]);
    assert_eq!([1.0, 2.0, -1.0, f32::NEG_INFINITY].map(quantized), [32767, 32767, -32767, -32767]);
    assert_eq!([f32::NAN, f32::from_bits(0x7FC0_1234), f32::from_bits(0xFFC0_4321)].map(quantized), [0; 3]);
}

// ===================== MP3 =====================

/// Frames of 44.1 kHz with one channel that all sound different.
fn layer3_frames(count: usize) -> Vec<Vec<u8>> {
    let granule = |i: usize| vec![layer3::draft(&[(i % 50) as i32 + 3, -2, 9, 4])];
    (0..count).map(|i| layer3::MONO_44.frame(&[granule(2 * i), granule(2 * i + 1)])).collect()
}

fn layer3_sound(frames: &[Vec<u8>]) -> Vec<f32> {
    let (mut decoder, mut out) = (mp3::tests::All::default(), vec![Vec::new()]);
    frames.iter().for_each(|frame| assert!(decoder.decode(frame, &mut out).unwrap()));
    out.remove(0)
}

/// A frame with the tag of LAME: how many frames follow, and the samples to
/// leave out at both ends.
fn layer3_tag(count: u32, delay: u32, padding: u32) -> Vec<u8> {
    let mut frame = layer3::MONO_44.frame(&[vec![layer3::draft(&[])], vec![layer3::draft(&[])]]);
    let fields = [&b"Info"[..], &words(&[1, count]), b"LAME3.100", &[0; 12], &(delay << 12 | padding).to_be_bytes()[1..]];
    let fields = fields.concat();
    frame[21..21 + fields.len()].copy_from_slice(&fields);
    frame
}

#[test]
fn a_tag_states_which_samples_an_mp3_file_plays() {
    let frames = layer3_frames(20);
    let all = layer3_sound(&frames);
    let (sound, samples) = heard(&frames.concat()).unwrap();
    assert!(samples == all);
    assert_eq!((sound.codec, sound.profile, sound.frames, sound.needed), ("mp3", "MPEG-1 Layer III", 20, 20));
    assert_eq!((sound.priming, sound.trailing, sound.silence, sound.start_time), (0, 0, 0, 0.0));
    assert_eq!(sound.trim_source, "none");

    let (sound, samples) = heard(&[layer3_tag(20, 576, 1000), frames.concat()].concat()).unwrap();
    assert!(samples == all[1105..20 * 1152 - 471]);
    assert_eq!((sound.priming, sound.trailing, sound.frames, sound.trim_source), (1105, 471, 20, "info_tag"));
    assert_eq!(sound.duration, sound.samples as f64 / 44100.0);
    // Two files in a row: the padding of the first one lies between them.
    let (sound, samples) = heard(&[layer3_tag(12, 576, 1000), frames.concat()].concat()).unwrap();
    assert!(samples == [&all[1105..12 * 1152 - 471], &all[12 * 1152..]].concat());
    assert_eq!((sound.priming, sound.trailing, sound.samples), (1105, 0, samples.len() as u64));
    let (sound, samples) = heard(&[layer3_tag(1, 576, 1000), frames.concat()].concat()).unwrap();
    assert!(samples == all[1152..]);
    assert_eq!((sound.priming, sound.trailing), (1152, 0));
    // Nothing is left.
    let nothing = [layer3_tag(1, 576, 1000), frames[0].clone()].concat();
    assert_eq!(code(&nothing), "no_samples");
}

#[test]
fn the_first_frames_can_lack_their_data() {
    // The first frame refers to data in front of the file.
    let mut frames = layer3_frames(6);
    frames[0][4] = 1;
    let file = TestFile::new(&frames.concat());
    let sound = Sound::open(file.path(), 1).unwrap();
    let mut samples: Vec<f32> = Vec::new();
    let decoded = sound.decode(|block| Ok(samples.extend(&block[0]))).unwrap();
    assert_eq!(decoded, Decoded { frames: 6, silent_frames: 1, md5: None });
    assert_eq!(samples.len(), 6 * 1152);
    assert!(samples[..1152].iter().all(|sample| *sample == 0.0));
}

/// What `decode` hands on and returns, with so many threads and frames for
/// each. The block with the number `last` cannot be written.
fn divided(sound: &Sound, workers: usize, piece: usize, last: usize) -> (Vec<Vec<u32>>, String) {
    let mut blocks = Vec::new();
    let decoded = sound.decode_with(workers, piece, |block| match blocks.len() == last {
        true => Err(corrupt("write_failed", "no space")),
        false => Ok(blocks.push(block.iter().flatten().map(|sample| sample.to_bits()).collect())),
    });
    (blocks, format!("{decoded:?}"))
}

#[test]
fn the_division_among_threads_changes_nothing() {
    let mut damaged = track(150);
    damaged.units[131][0] = 0xFF;
    let edits = [(4410, -1), (44100, 1024), (0, 0), (30 * 1024, 100 * 1024), (900, -1), (5000, 700), (300, -1)];
    let mut pausing = lasting(150, &[1024, 1024, 9000, 1024, 1024, 40000, 1024]);
    pausing.samples[90].duration = 5000;
    let (first, second) = (layer3_frames(150), layer3::MONO_44);
    // One granule in a frame.
    let second = layer3::Kind { rate: 4, ..second };
    let lines = |i: usize| layer3::draft(&[(i * 7 % 50) as i32 + 3, -2, 9, 4]);
    let second: Vec<Vec<u8>> = (0..150).map(|i| second.frame(&[vec![lines(i)]])).collect();
    let mut without = first.clone();
    // The data of the first frame begins in front of the file.
    without[0][4] = 1;
    let mut broken = second.clone();
    broken[133].truncate(100);
    // What a frame has behind its end does not count, but takes space.
    let mut large = track(130);
    for (i, unit) in large.units.iter_mut().enumerate() {
        unit.resize(if i % 5 == 1 { 1 << 18 } else { 50000 }, 0);
        large.samples[i].size = unit.len() as u32;
    }
    assert!(all(&large) == all(&track(130)));
    let files = [
        movie(44100, &edited(track(150), &edits)),
        movie(44100, &pausing),
        movie(44100, &damaged),
        [layer3_tag(80, 576, 1000), first.concat()].concat(),
        without.concat(),
        second.concat(),
        broken.concat(),
        movie(44100, &large),
    ];
    for (number, file) in files.iter().enumerate() {
        let file = TestFile::new(file);
        let Ok(sound) = Sound::open(file.path(), 1) else {
            assert_eq!(number, 6);
            continue;
        };
        let expected = divided(&sound, 1, usize::MAX, usize::MAX);
        let is_right = expected.0.len() > 1 && expected.1.starts_with(if number == 2 { "Err" } else { "Ok" });
        assert!(is_right, "file {number}: {} blocks, {}", expected.0.len(), expected.1);
        for (workers, piece) in [(1, 1), (1, 64), (2, 3), (3, 2), (4, 64), (8, 7)] {
            let found = divided(&sound, workers, piece, usize::MAX);
            assert!(found == expected, "file {number}, {workers} threads, {piece} frames each: {}", found.1);
        }
        let (blocks, end) = divided(&sound, 4, 7, 1);
        assert!(blocks == expected.0[..1] && end.contains("no space"), "file {number}: {end}");
    }
}

#[test]
fn few_bytes_are_ahead_of_the_output() {
    // Frames of this size, and how many of them can be in the memory: small
    // ones as many as six pieces and the next one have, large ones few.
    for (size, most) in [(100, 7 * 64 + 1), (3000, 420), (1 << 17, 13), (1 << 20, 4), (1 << 24, 4)] {
        for workers in [1, 4] {
            let mut frames = Vec::new();
            let mut largest = 0;
            let end = decode_frames(
                [workers, PIECE],
                [1, 1, 1],
                || (),
                |_, _: &Arc<()>, out| Ok(out[0].push(0.0)),
                |_, _| Ok(()),
                |push| {
                    for number in 0..700 {
                        let unit = Arc::new(());
                        frames.push(Arc::downgrade(&unit));
                        push(Coming { unit, size, number, time: 0.0, position: 0, is_first: number == 0 })?;
                        largest = largest.max(frames.iter().filter(|frame| frame.strong_count() > 0).count());
                    }
                    Ok(())
                },
            );
            assert!(end.is_ok() && largest <= most, "{size} bytes, {workers} threads: {largest} frames");
        }
    }
}

#[test]
fn a_place_without_sound_in_an_mp3_file_is_named() {
    let frames = layer3_frames(12);
    let length = frames[0].len();
    let error = |file: Vec<u8>| {
        let error = heard(&file).err().unwrap();
        (error.category, error.code, error.details.unwrap())
    };
    let named = |category: &str, code: &str, position: usize| {
        let details = format!("{{\"frame\":5,\"time\":{:.6},\"position\":{position}}}", 5.0 * 1152.0 / 44100.0);
        (category.to_string(), code.to_string(), details)
    };
    let (front, rest) = (frames[..5].concat(), frames[5..].concat());
    // A frame that is cut, bytes between two frames, and another rate.
    let cut = [&front[..], &frames[5][..100]].concat();
    assert_eq!(error(cut), named("corrupt_file", "truncated", 5 * length));
    let garbage = [&front[..], &[1; 40], &rest].concat();
    assert_eq!(error(garbage), named("corrupt_file", "invalid_bitstream", 5 * length));
    let granules = [vec![layer3::draft(&[5])], vec![layer3::draft(&[5])]];
    let other = layer3::Kind { rate: 1, ..layer3::MONO_44 }.frame(&granules).repeat(4);
    assert_eq!(error([front.clone(), other].concat()), named("unsupported_format", "unsupported_format", 5 * length));
    // A frame that contradicts itself: its values do not fit into its length.
    let mut damaged = frames.clone();
    damaged[5][6..12].fill(0xFF);
    assert_eq!(error(damaged.concat()), named("corrupt_file", "invalid_bitstream", 5 * length));
    // The time is that of the output: without the samples in front of it, and
    // for frames of 576 samples at the lower rates.
    let time = |file: Vec<u8>| error(file).2.split(&[':', ','][..]).nth(3).unwrap().parse::<f64>().unwrap();
    let tag = layer3_tag(12, 576, 1000);
    assert_eq!(time([&tag[..], &damaged.concat()].concat()), ((5.0 * 1152.0 - 1105.0) / 44100.0f64 * 1e6).round() / 1e6);
    let tag = layer3_tag(3, 576, 1000);
    assert_eq!(time([&tag[..], &damaged.concat()].concat()), ((5.0 * 1152.0 - 1105.0 - 471.0) / 44100.0f64 * 1e6).round() / 1e6);
    damaged.rotate_left(5);
    assert_eq!(time([&tag[..], &damaged.concat()].concat()), 0.0);
    let low = layer3::Kind { rate: 4, ..layer3::MONO_44 };
    let mut damaged = vec![low.frame(&granules[..1]); 12];
    damaged[5][6..12].fill(0xFF);
    assert_eq!(time(damaged.concat()), 5.0 * 576.0 / 24000.0);
    // A tag between two frames has no sound. The frames behind it still count.
    let tag = [&b"ID3\x04\0\0\0\0\0\x14"[..], &[0; 20]].concat();
    let (sound, samples) = heard(&[front, tag, rest].concat()).unwrap();
    assert!(samples == layer3_sound(&frames));
    assert_eq!(sound.frames, 12);
}

#[test]
fn other_sound_has_no_decoder() {
    // Layer II with a rate that no standard has, and a WAV file.
    let (header, frame) = layer_two([0xFF, 0xE5, 0x84, 0xC0]);
    assert_eq!((header.sample_rate, code(&frame.repeat(5))), (12000, "unsupported_profile".to_string()));
    let format = [&b"RIFF"[..], &36u32.to_le_bytes(), b"WAVEfmt ", &16u32.to_le_bytes(), &[1, 0, 1, 0]].concat();
    let wav = [&format[..], &44100u32.to_le_bytes(), &88200u32.to_le_bytes(), &[2, 0, 16, 0], b"data", &[0; 4]].concat();
    assert_eq!(code(&wav), "unsupported_format");
    assert_eq!(Sound::open("/nonexistent/file.mp4", 1).err().unwrap().code, "file_not_found");
    let file = TestFile::new(&layer3_frames(3).concat());
    assert_eq!(Sound::open(file.path(), 2).err().unwrap().code, "track_out_of_range");
}

fn layer_two(head: [u8; 4]) -> (mpeg_audio::Header, Vec<u8>) {
    let header = mpeg_audio::Header::read(&[&head[..], &[0; 60]].concat()).unwrap();
    let mut frame = head.to_vec();
    frame.resize(header.length as usize, 0);
    assert_eq!(header.layer, 2);
    (header, frame)
}

#[test]
fn layer_two_is_decoded() {
    // No bits are allocated to any subband, which means silence (ISO/IEC 11172-3 §2.4.2.5).
    let (header, frame) = layer_two([0xFF, 0xFD, 0x90, 0xC0]);
    let file = TestFile::new(&frame.repeat(5));
    let sound = Sound::open(file.path(), 1).unwrap();
    assert_eq!((sound.codec, sound.profile, sound.channels, sound.samples), ("mp2", "MPEG-1 Layer II", 1, 5 * 1152));
    let mut samples = Vec::new();
    sound.decode(|block| R::Ok(samples.extend_from_slice(&block[0]))).unwrap();
    assert!(samples.len() == 5 * header.samples() as usize && samples.iter().all(|&sample| sample == 0.0));
}

#[test]
fn a_wav_file_is_sound_for_those_who_ask_for_it() {
    let samples: Vec<i16> = (0..70000).map(|i| (i * 31 % 20011) as i16 - 9000).collect();
    let data: Vec<u8> = samples.iter().flat_map(|sample| sample.to_le_bytes()).collect();
    let of = |channels: u16, mask: Option<u32>| {
        let count = samples.len() as u64 / u64::from(channels);
        [&crate::wav::header_with(8000, channels, [16, 16], mask, count)[..], &data].concat()
    };
    let file = TestFile::new(&of(2, None));
    let sound = Sound::open_any(file.path(), 1).unwrap();
    assert_eq!((sound.codec, sound.samples, sound.bits, sound.mask), ("pcm_s16le", 35000, Some(16), None));
    let mut found = [Vec::new(), Vec::new()];
    sound.decode_exact(|block| R::Ok(found.iter_mut().zip(block).for_each(|(all, part)| all.extend_from_slice(part)))).unwrap();
    for (channel, found) in found.iter().enumerate() {
        assert!(found.iter().copied().eq(samples.iter().skip(channel).step_by(2).map(|&sample| i32::from(sample))));
    }
    // Which loudspeakers the channels belong to is kept.
    let file = TestFile::new(&of(4, Some(0x107)));
    assert_eq!(Sound::open_any(file.path(), 1).unwrap().mask, Some(0x107));
    // More bits than channels, and reserved ones.
    for (channels, stated, mask) in [(2, 0x3F, None), (2, 0x3C, Some(0xC)), (1, 0x3, Some(0x1)), (4, 0x8000_0000, Some(0)), (4, 0xFFFF_FFFF, Some(0xF))] {
        let file = TestFile::new(&of(channels, Some(stated)));
        assert_eq!(Sound::open_any(file.path(), 1).unwrap().mask, mask, "{channels} channels, {stated:#X}");
    }
    assert_eq!(Sound::open(file.path(), 1).err().unwrap().code, "unsupported_format");
}

/// A FLAC track whose frames have so many samples and last so long. The samples
/// of a frame have its number, from 1 on.
fn lossless(frames: &[(usize, u32)], infos: &[Vec<u8>]) -> TestTrack {
    let units: Vec<Vec<u8>> = frames.iter().enumerate().map(|(i, frame)| still(i as u8, frame.0, i as i16 + 1)).collect();
    let samples = units.iter().zip(frames).map(|(unit, frame)| Stated { size: unit.len() as u32, duration: frame.1, shift: 0, sync: true });
    let fields = [&[0, 0, 0, 0, 0, 0, 0, 1][..], &[0; 8], &[0, 1, 0, 16, 0, 0, 0, 0, 0xBB, 0x80, 0, 0]].concat();
    let entry = |info: &Vec<u8>| {
        let config = boxed(b"dfLa", &[&[0, 0, 0, 0, 0x80, 0, 0, 34][..], info].concat());
        boxed(b"fLaC", &[&fields[..], &config].concat())
    };
    TestTrack { entries: infos.iter().map(entry).collect(), timescale: 48000, samples: samples.collect(), units, ..sound(0) }
}

/// The samples of [`lossless`], and where pauses lie behind its frames.
fn exact(file: &[u8]) -> R<(Sound, Vec<i32>, Decoded)> {
    let file = TestFile::new(file);
    let sound = Sound::open(file.path(), 1)?;
    let mut samples = Vec::new();
    let decoded = sound.decode_exact(|block| {
        samples.extend(&block[0]);
        Ok(())
    })?;
    Ok((sound, samples, decoded))
}

#[test]
fn a_pause_is_found_whatever_the_size_of_the_frames() {
    // 50 ms behind a long frame, and behind a short one among long ones that
    // lasts as long as they do.
    for (at, size, duration) in [(10, 4096, 4096 + 2400), (10, 1000, 4096), (10, 1000, 1000 + 768)] {
        let mut frames = vec![(4096, 4096); 30];
        frames[at] = (size, duration);
        let track = lossless(&frames, &[stated([16, 4096], 0, [0; 16])]);
        let (sound, samples, _) = exact(&movie(48000, &track)).unwrap();
        let pause = duration as usize - size;
        let expected: Vec<i32> = frames.iter().enumerate().flat_map(|(i, frame)| {
            let silence = if i == at { pause } else { 0 };
            std::iter::repeat_n(i as i32 + 1, frame.0).chain(std::iter::repeat_n(0, silence))
        }).collect();
        assert!(samples == expected, "{size} {duration}: {} {}", samples.len(), expected.len());
        assert_eq!((sound.silence, sound.drift), (pause as u64, 0.0));
    }
}

#[test]
fn flac_of_two_recordings_has_one_decoder() {
    let (one, other) = (stated([4096, 4096], 8192, [1; 16]), stated([1000, 1000], 2000, [2; 16]));
    let frames = [(4096, 4096), (4096, 4096), (1000, 1000), (1000, 1000)];
    let track = TestTrack { second_from: 2, ..lossless(&frames, &[one.clone(), other]) };
    let (_, samples, decoded) = exact(&movie(48000, &track)).unwrap();
    assert_eq!((samples.len(), samples[8191], samples[8192], decoded.md5), (10192, 2, 3, None));
    let mut stereo = stated([1000, 1000], 2000, [2; 16]);
    stereo[12] |= 2;
    let track = TestTrack { second_from: 2, ..lossless(&frames, &[one, stereo]) };
    assert_eq!(code(&movie(48000, &track)), "unsupported_format");
}

#[test]
fn the_checksum_of_a_file_counts_even_if_its_length_is_unknown() {
    let mut md5 = Md5::default();
    (1..=3i16).for_each(|value| md5.update(&value.to_le_bytes().repeat(64)));
    let md5 = md5.finish();
    let file = |total: u32, md5: [u8; 16]| {
        let frames: Vec<u8> = (0..3).flat_map(|i| still(i, 64, i as i16 + 1)).collect();
        [&b"fLaC\x80\0\0\x22"[..], &stated([64, 64], total, md5), &frames].concat()
    };
    for total in [0, 192] {
        assert_eq!(exact(&file(total, md5)).unwrap().2.md5, Some(md5));
        assert_eq!(exact(&file(total, [7; 16])).err().unwrap().code, "invalid_bitstream");
        assert_eq!(exact(&file(total, [0; 16])).unwrap().2.md5, None);
    }
}

#[test]
fn a_thread_of_its_own_finds_the_same_checksum() {
    let samples = [0, 1].map(|channel| (0..70_001u32).map(|i| (2 * i + channel).wrapping_mul(2_654_435_761) as i32 >> 8).collect());
    let mut bytes = Vec::new();
    interleave(&samples, 0..70_001, 3, &mut bytes, i32::to_le_bytes);
    let mut expected = Md5::default();
    expected.update(&bytes);
    let expected = expected.finish();
    for sizes in [[1, 63, 64, 1000], [20_000, 1, 16_384, 16_383], [70_001; 4]] {
        let found = [false, true].map(|is_beside| std::thread::scope(|scope| {
            let (mut checksum, mut from) = (Checksum::new(scope, 2, 3, is_beside), 0);
            for size in sizes.iter().cycle() {
                let to = (from + size).min(70_001);
                checksum.update(&samples, from..to);
                from = to;
                if from == 70_001 {
                    break;
                }
            }
            checksum.finish()
        }));
        assert_eq!(found, [expected; 2], "{sizes:?}");
    }
    assert_eq!(std::thread::scope(|scope| Checksum::new(scope, 1, 2, true).finish()), Md5::default().finish());
}

/// Frames of AC-3 in which each channel, in the order of a WAV file, has a tone of
/// its own: so many periods in a frame.
fn ac3_frames(count: usize, channels: usize) -> Vec<Vec<u8>> {
    let mut encoder = ac3::Encoder::new(48000, channels, [192, 192, 0, 0, 0, 448][channels - 1]).unwrap();
    let value = |n: usize, channel: usize| {
        let periods = if channels == 6 && channel == 3 { 2 } else { 16 * (channel + 1) };
        (8000.0 * crate::math::sin_pi((n * periods % 1536) as f64 / 768.0)) as i16
    };
    let frame = |_| (0..1536).flat_map(|n| (0..channels).map(move |channel| value(n, channel))).collect::<Vec<i16>>();
    (0..count).map(frame).map(|pcm| encoder.encode(&pcm).unwrap()).collect()
}

fn ac3_track(units: Vec<Vec<u8>>, channels: u16) -> TestTrack {
    let config = crate::mux::new_entries::ac3(&units[0]).unwrap().unwrap();
    let entry = crate::mux::new_entries::sound(b"ac-3", &config, 48000, channels, 16).unwrap();
    let samples = units.iter().map(|unit| Stated { size: unit.len() as u32, duration: 1536, shift: 0, sync: true });
    TestTrack { entries: vec![entry], timescale: 48000, samples: samples.collect(), units, ..sound(0) }
}

/// The samples of all channels.
fn every(file: &[u8]) -> R<(Sound, Vec<Vec<f32>>)> {
    let file = TestFile::new(file);
    let sound = Sound::open(file.path(), 1)?;
    let mut all = vec![Vec::new(); sound.channels];
    sound.decode(|block| Ok(all.iter_mut().zip(block).for_each(|(all, block)| all.extend(block))))?;
    Ok((sound, all))
}

#[test]
fn ac3_has_its_channels_in_the_order_of_a_wav_file() {
    for channels in [1, 2, 6] {
        let units = ac3_frames(4, channels);
        let raw = every(&units.concat()).unwrap();
        for file in [progressive(&[ac3_track(units.clone(), channels as u16)]), units.concat()] {
            let (sound, all) = every(&file).unwrap();
            assert_eq!((sound.codec, sound.channels, sound.samples, sound.bits), ("ac3", channels, 4 * 1536, None));
            assert_eq!(sound.mask, (channels == 6).then_some(0x60F));
            assert_eq!(sound.dialogue_level, Some(-31));
            assert!(all == raw.1);
            for (channel, samples) in all.iter().enumerate() {
                // What the encoder gets is delayed by a block. A whole frame is compared with each tone.
                let samples = &samples[1536..3072];
                let level = |periods: usize| {
                    let sum = |shift: usize| samples.iter().enumerate().map(|(n, &x)| {
                        x as f64 * crate::math::sin_pi(((n * periods + shift) % 1536) as f64 / 768.0)
                    }).sum::<f64>() / 768.0;
                    (sum(0) * sum(0) + sum(384) * sum(384)).sqrt()
                };
                for other in 0..channels {
                    let periods = if channels == 6 && other == 3 { 2 } else { 16 * (other + 1) };
                    let (found, expected) = (level(periods), if other == channel { 8000.0 / 32768.0 } else { 0.0 });
                    assert!((found - expected).abs() < 0.005, "{channels} channels, {channel}, tone {other}: {found}");
                }
            }
        }
    }
}

#[test]
fn ac3_is_the_same_however_it_is_divided() {
    let file = TestFile::new(&movie(48000, &edited(ac3_track(ac3_frames(150, 2), 2), &[(70000, 5000), (4410, -1), (90000, 100000)])));
    let sound = Sound::open(file.path(), 1).unwrap();
    let expected = divided(&sound, 1, usize::MAX, usize::MAX);
    assert!(expected.0.len() > 1 && expected.1.starts_with("Ok"), "{}", expected.1);
    for (workers, piece) in [(1, 1), (2, 3), (4, 64), (8, 7)] {
        assert!(divided(&sound, workers, piece, usize::MAX) == expected, "{workers} threads, {piece} frames each");
    }
}

#[test]
fn the_entry_of_ac3_can_be_that_of_aac() {
    let units = ac3_frames(3, 2);
    let mut entry = aac(MONO_44, 0);
    let at = inside(&entry, b"esds");
    entry[at + 11] = 0xA5;
    let track = TestTrack { entries: vec![entry], ..ac3_track(units.clone(), 2) };
    assert!(every(&progressive(&[track])).unwrap().1 == every(&units.concat()).unwrap().1);
}

#[test]
fn ac3_of_two_recordings_has_one_decoder() {
    let first = ac3_track(ac3_frames(6, 2), 2);
    let twice = |second: Vec<u8>, from| progressive(&[TestTrack { entries: vec![first.entries[0].clone(), second], second_from: from, ..first.clone() }]);
    let same = every(&twice(first.entries[0].clone(), 3)).unwrap();
    assert_eq!((same.0.samples, same.0.dialogue_level), (6 * 1536, Some(-31)));
    // Another codec for the second part.
    assert_eq!(code(&twice(aac(MONO_44, 0), 3)), "unsupported_format");
}

#[test]
fn a_part_of_ac3_sounds_like_the_whole() {
    let units = ac3_frames(20, 2);
    let whole = every(&units.concat()).unwrap().1;
    // The first 256 samples of a frame need the frame in front of it.
    let (sound, part) = every(&movie(48000, &edited(ac3_track(units, 2), &[(10000, 5 * 1536 + 20)]))).unwrap();
    assert_eq!(sound.samples, 10000);
    assert!((0..2).all(|channel| part[channel] == whole[channel][7700..17700]));
}

#[test]
fn ac3_that_changes_or_is_damaged_is_refused() {
    let units = ac3_frames(4, 2);
    let with = |at: usize, unit: Vec<u8>| {
        let mut units = units.clone();
        units[at] = unit;
        code(&progressive(&[ac3_track(units, 2)]))
    };
    assert_eq!(with(2, units[2].clone()), "");
    assert_eq!(with(2, ac3_frames(1, 1).remove(0)), "unsupported_format");
    let mut damaged = units[2].clone();
    damaged[300] ^= 1;
    assert_eq!(with(2, damaged), "invalid_bitstream");
    assert_eq!(with(2, units[2][..500].to_vec()), "invalid_bitstream");
    // Two frames in a sample of AC-3 are more than its 1,536 samples.
    assert_eq!(with(2, units[2].repeat(2)), "invalid_bitstream");
}

#[test]
fn another_rate_is_noticed_although_decoding_begins_behind_the_change() {
    let mut others = ac3::Encoder::new(44100, 2, 192).unwrap();
    let mut units = ac3_frames(4, 2);
    units.extend((0..8).map(|_| others.encode(&[500; 2 * 1536]).unwrap()));
    let part = |from: i32| code(&movie(48000, &edited(ac3_track(units.clone(), 2), &[(1536, from * 1536)])));
    assert_eq!(part(1), "");
    assert_eq!(part(9), "unsupported_format");
}

#[test]
fn files_of_ac3_are_read_to_their_end() {
    let units = ac3_frames(5, 2);
    let (whole, size) = (units.concat(), units[0].len());
    let read = |file: &[u8]| {
        let file = TestFile::new(file);
        let sound = Sound::open(file.path(), 1)?;
        let movie = crate::movie::Movie::open(file.path())?;
        let foreign = movie.foreign.as_ref().unwrap();
        Ok::<_, PErr>((sound.frames, foreign.format, foreign.unrecognized, foreign.left_out.len()))
    };
    assert_eq!(read(&whole).unwrap(), (5, "ac3", 0, 0));
    assert_eq!(read(&units[0]).unwrap(), (1, "ac3", 0, 0));
    // The last frame is not whole, or so short that its header is not.
    assert_eq!(read(&whole[..4 * size + 100]).unwrap(), (4, "ac3", 100, 1));
    assert_eq!(read(&whole[..4 * size + 5]).unwrap(), (4, "ac3", 5, 1));
    assert_eq!(read(&whole[..size - 1]).unwrap_err().code, "truncated");
    // Tags of MP3 files.
    let id3 = [&b"ID3\x04\0\0\0\0\0\x05"[..], b"title"].concat();
    assert_eq!(read(&[&id3[..], &whole].concat()).unwrap(), (5, "ac3", 0, 1));
    let tag = [&b"TAG"[..], &[0; 125]].concat();
    assert_eq!(read(&[&whole[..], &tag].concat()).unwrap(), (5, "ac3", 128, 0));
    // Something between two frames, and another number of channels.
    assert_eq!(read(&[&whole[..4 * size], &[7; 20], &whole].concat()).unwrap_err().code, "invalid_bitstream");
    assert_eq!(read(&[&whole[..4 * size], &ac3_frames(2, 1).concat()[..]].concat()).unwrap_err().code, "unsupported_format");
}

#[test]
fn files_of_aac_are_read_like_their_frames_in_a_movie() {
    let units: Vec<Vec<u8>> = (0..9).map(frame).collect();
    let header = |size: usize| {
        let length = size + 7;
        // AAC LC, 44.1 kHz, one channel.
        [0xFF, 0xF1, 0x50, 0x40 | (length >> 11) as u8, (length >> 3) as u8, (length << 5) as u8 | 0x1F, 0xFC]
    };
    let file = units.iter().flat_map(|unit| [&header(unit.len())[..], unit].concat()).collect::<Vec<u8>>();
    let (sound, samples) = heard(&file).unwrap();
    assert_eq!((sound.codec, sound.sample_rate, sound.channels, sound.samples), ("aac", 44100, 1, 9 * 1024));
    assert!(samples == all(&track(9)));
    // Frames of several blocks, and frames that do not state their channels.
    for (at, value) in [(6, 0xFD), (3, 0)] {
        let mut other = [0xFF, 0xF1, 0x50, 0x80, 0x01, 0x40, 0xFC, 0, 0, 0];
        other[at] = value;
        let error = heard(&other.repeat(3)).err().unwrap();
        assert!(error.code == "unsupported_format" && error.message.contains("AAC"), "{}", error.message);
    }
}
