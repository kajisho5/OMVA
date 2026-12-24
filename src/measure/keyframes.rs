//! When a movie shows the key frames of its video tracks. The rules are those
//! of the analyze specification, §5 and §12.

use crate::decimal::fixed6;
use crate::edit_list::{Edit, NORMAL_RATE};
use crate::movie::Movie;
use crate::{picture, R};

/// The key frames of a video track.
pub struct KeyFrames {
    /// The index of the track among all tracks.
    pub track: usize,
    /// The times at which the movie begins to show them, in seconds with six
    /// decimal places, or why they cannot be stated.
    pub times: R<Vec<String>>,
}

/// The key frames of all video tracks, derived in two ways.
pub struct Map {
    pub tracks: Vec<KeyFrames>,
    /// How many times each way found.
    pub counts: [usize; 2],
    /// Whether both found the same times.
    pub is_right: bool,
}

pub fn map(movie: &Movie) -> Map {
    let mut map = Map { tracks: Vec::new(), counts: [0; 2], is_right: true };
    for track in (0..movie.tracks.len()).filter(|&i| movie.tracks[i].kind == "video") {
        let times = follow(movie, track);
        if let Ok(times) = &times {
            let again = look_up(movie, track);
            map.counts = [map.counts[0] + times.len(), map.counts[1] + again.len()];
            map.is_right &= *times == again;
        }
        let text = |times: Vec<i128>| times.iter().map(|&t| fixed6(t, movie.clock.rate)).collect();
        map.tracks.push(KeyFrames { track, times: times.map(text) });
    }
    map
}

/// Follow the movie from picture to picture.
fn follow(movie: &Movie, track: usize) -> R<Vec<i128>> {
    let line = picture::timeline(movie, track)?;
    line.check_repeats()?;
    let is_key: Vec<bool> = movie.tracks[track].samples.iter().map(|s| s.sync).collect();
    Ok(line.shown().filter(|s| is_key[s.sample]).map(|s| s.start).collect())
}

/// Look for the key frames alone, in each edit of the edit list. The media shows
/// each of them until the next later composition time of the track.
fn look_up(movie: &Movie, track: usize) -> Vec<i128> {
    let track = &movie.tracks[track];
    let ticks = |units: i64| movie.clock.ticks(units, track.timescale);

    let mut pictures: Vec<(i64, bool)> = track.samples.iter().map(|s| (s.composition(), s.sync)).collect();
    // Pictures with the same time stay in decoding order: only the last of them
    // is seen.
    pictures.sort_by_key(|p| p.0);
    let Some(end) = track.samples.iter().map(|s| s.composition() + s.duration as i64).max() else { return Vec::new() };
    let (first, last) = (pictures[0], pictures[pictures.len() - 1]);
    pictures.push((end, false));
    let keys: Vec<(i128, i128)> = pictures
        .windows(2)
        .filter(|pair| pair[0].1)
        .map(|pair| (ticks(pair[0].0), ticks(pair[1].0)))
        .filter(|(from, to)| from < to)
        .collect();

    // What each edit plays: from when on, and from where to where in the media.
    // It can be nothing but a last picture that has no duration.
    let whole = [Edit { segment_duration: 0, media_time: 0, media_rate: NORMAL_RATE }];
    let edits = track.edits.as_deref().filter(|edits| !edits.is_empty()).unwrap_or(&whole);
    let (mut at, mut played) = (-movie.start, Vec::new());
    for (i, edit) in edits.iter().enumerate() {
        let length = movie.clock.ticks(edit.segment_duration as i64, movie.timescale);
        if edit.media_time >= 0 && (length > 0 || i + 1 == edits.len()) {
            let begin = ticks(edit.media_time);
            let stop = if length > 0 { begin + length } else { i128::MAX };
            let (from, to) = (begin.max(ticks(first.0)), stop.min(ticks(end)));
            if from < to || (from == to && to == ticks(end) && last.0 == end) {
                played.push((at + from - begin, from, to));
            }
        }
        at += length;
    }

    let mut shown = Vec::new();
    for &(start, from, to) in &played {
        let seen = keys[keys.partition_point(|key| key.1 <= from)..].iter().take_while(|key| key.0 < to);
        shown.extend(seen.map(|key| start + key.0.max(from) - from));
    }
    // A last picture without a duration is seen if nothing follows it.
    if let Some(&(start, from, to)) = played.last() {
        if last == (end, true) && to == ticks(end) {
            shown.push(start + to - from);
        }
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Input;
    use crate::test_files::*;

    fn map_of(content: &[u8]) -> Map {
        let file = TestFile::new(content);
        let map = map(&Movie::read_input(Input::open(file.path()).unwrap()).unwrap());
        assert!(map.is_right, "the two ways differ: {:?}", map.counts);
        map
    }

    fn times(track: TestTrack) -> Vec<String> {
        let mut map = map_of(&progressive(&[track]));
        assert_eq!((map.tracks.len(), map.tracks[0].track), (1, 0));
        let times = map.tracks.remove(0).times.unwrap();
        assert_eq!(map.counts[0], times.len());
        times
    }

    /// Twelve pictures, 1/30 s each: 0 2 1 3 | 4 6 5 7 | 8 10 9 11 in the order
    /// in which they are shown. The first of each group is a key frame. The
    /// media begins at 1024 units of 1/15360 s, and a part of the edit list is
    /// (length in 1/48000 s, media time).
    fn with_edits(edits: &[(u32, i32)]) -> Vec<String> {
        times(TestTrack { edits: edits.iter().map(|e| (e.0, e.1, NORMAL)).collect(), ..video(12) })
    }

    #[test]
    fn the_times_are_those_at_which_the_movie_shows_them() {
        let all = 12 * 1600;
        assert_eq!(with_edits(&[(all, 1024)]), ["0.000000", "0.133333", "0.266667"]);
        // Without an edit list, it shows nothing in front of the first picture.
        assert_eq!(with_edits(&[]), ["0.066667", "0.200000", "0.333333"]);
        // A part without a length goes on until the end, if it is the last one.
        assert_eq!(with_edits(&[(0, 1024)]), ["0.000000", "0.133333", "0.266667"]);
        assert_eq!(with_edits(&[(0, 1024), (1600, 1024)]), ["0.000000"]);
        assert_eq!(with_edits(&[(0, 1024 + 256), (1600, 1024 + 512)]), [""; 0]);
        // Late by a second.
        assert_eq!(with_edits(&[(48000, -1), (all, 1024)]), ["1.000000", "1.133333", "1.266667"]);
        assert_eq!(with_edits(&[(48000, -1)]), [""; 0]);
    }

    #[test]
    fn only_what_the_movie_shows_has_a_time() {
        // It begins within the third picture, and the first group is hidden.
        assert_eq!(with_edits(&[(9 * 1600, 1024 + 2 * 512 + 256)]), ["0.050000", "0.183333"]);
        // It begins within the first key frame, and with the second.
        assert_eq!(with_edits(&[(9 * 1600, 1024 + 256)]), ["0.000000", "0.116667", "0.250000"]);
        assert_eq!(with_edits(&[(8 * 1600, 1024 + 4 * 512)]), ["0.000000", "0.133333"]);
        // It ends where the third begins, and shortly behind that.
        assert_eq!(with_edits(&[(8 * 1600, 1024)]), ["0.000000", "0.133333"]);
        assert_eq!(with_edits(&[(8 * 1600 + 1, 1024)]), ["0.000000", "0.133333", "0.266667"]);
        // The second group twice, a pause, and the first.
        let second = (4 * 1600, 1024 + 4 * 512);
        let shown = with_edits(&[second, second, (48000, -1), (4 * 1600, 1024)]);
        assert_eq!(shown, ["0.000000", "0.133333", "1.266667"]);
    }

    #[test]
    fn a_picture_that_is_replaced_at_once_is_not_shown() {
        let of = |changes: &[(usize, u32, i32, bool)]| {
            let mut track = TestTrack { edits: Vec::new(), ..video(8) };
            for &(i, duration, shift, sync) in changes {
                track.samples[i] = Stated { size: 40, duration, shift, sync };
            }
            times(track)
        };
        assert_eq!(of(&[]), ["0.066667", "0.200000"]);
        // The second picture has the time of the first one, and then also the
        // third, which is a key frame.
        assert_eq!(of(&[(1, 512, 512, false)]), ["0.200000"]);
        assert_eq!(of(&[(1, 512, 512, false), (2, 512, 0, true)]), ["0.066667", "0.200000"]);
        // A key frame that lasts no time, with the same offset for all.
        let of = |samples: [(u32, i32, bool); 4]| {
            let state = |(duration, shift, sync)| Stated { size: 40, duration, shift, sync };
            times(TestTrack { samples: samples.map(state).to_vec(), edits: Vec::new(), ..video(4) })
        };
        let still = |last| of([(512, 0, true), (last, 0, true), (512, 0, false), (last, 0, true)]);
        assert_eq!(still(512), ["0.000000", "0.033333", "0.100000"]);
        assert_eq!(still(0), ["0.000000", "0.066667"]);
        // The key frame that is shown last is not the last sample.
        assert_eq!(of([(512, 0, true), (512, 1024, true), (512, -512, false), (512, -512, false)]), ["0.000000", "0.100000"]);
        assert_eq!(of([(512, 0, true), (512, 1536, true), (512, -512, false), (512, -512, false)]), ["0.000000", "0.133333"]);
    }

    #[test]
    fn a_last_key_frame_without_a_duration_has_a_time_if_nothing_follows() {
        // Two pictures, at 1024 and at 1536 units. The media ends there.
        let of = |sync, edits: &[(u32, i32)]| {
            let state = |(duration, sync)| Stated { size: 40, duration, shift: 1024, sync };
            let edits = edits.iter().map(|e| (e.0, e.1, NORMAL)).collect();
            times(TestTrack { samples: [(512, true), (0, sync)].map(state).to_vec(), edits, ..video(2) })
        };
        let whole = (1600, 1024);
        assert_eq!(of(true, &[whole]), ["0.000000", "0.033333"]);
        assert_eq!(of(false, &[whole]), ["0.000000"]);
        // In front of the end, only the last picture, and nothing.
        assert_eq!(of(true, &[(1599, 1024)]), ["0.000000"]);
        assert_eq!(of(true, &[(1600, 1536)]), ["0.000000"]);
        assert_eq!(of(true, &[(1600, 1537)]), [""; 0]);
        // It stays only at the end of the last part that plays something.
        assert_eq!(of(true, &[whole, whole]), ["0.000000", "0.033333", "0.066667"]);
        assert_eq!(of(true, &[whole, (3200, 0)]), ["0.000000", "0.033333"]);
        assert_eq!(of(true, &[whole, (0, 1536), (1600, -1)]), ["0.000000", "0.033333"]);
        assert_eq!(of(true, &[(0, 1536), (1600, -1)]), [""; 0]);
    }

    #[test]
    fn every_picture_is_a_key_frame_if_the_file_names_none() {
        let mut track = video(4);
        track.samples.iter_mut().for_each(|s| s.sync = true);
        assert_eq!(times(track), ["0.000000", "0.033333", "0.066667", "0.100000"]);
        let empty = TestTrack { samples: Vec::new(), edits: Vec::new(), ..video(0) };
        assert_eq!(times(empty), [""; 0]);
    }

    #[test]
    fn a_track_whose_times_cannot_be_stated_does_not_hide_the_others() {
        let edits = vec![(6400, 1024, 2 * NORMAL)];
        let content = progressive(&[video(4), sound(2), TestTrack { edits, ..video(8) }, video(8)]);
        let map = map_of(&content);
        let state = |k: &KeyFrames| (k.track, k.times.as_ref().map(Vec::len).map_err(|e| format!("{}/{}", e.category, e.code)));
        let refused = Err("unsupported_format/unsupported_edit_list".to_string());
        assert_eq!(map.tracks.iter().map(state).collect::<Vec<_>>(), [(0, Ok(1)), (2, refused), (3, Ok(2))]);
        assert_eq!(map.counts, [3, 3]);
    }

    #[test]
    fn a_movie_that_repeats_its_pictures_without_end_is_refused() {
        // 1,100 pictures, 16,000 times.
        let edits = vec![(1_100 * 1600, 1024, NORMAL); 16_000];
        let map = map_of(&progressive(&[TestTrack { edits, ..video(1_100) }]));
        let error = map.tracks[0].times.as_ref().unwrap_err();
        assert_eq!((error.category.as_str(), error.code.as_str()), ("unsupported_format", "unsupported_edit_list"));
    }

    #[test]
    fn fragments_state_the_same_times() {
        let of = |time: u32, edits: Vec<(u32, i32, u32)>| {
            let track = TestTrack { edits, ..video(12) };
            let row = |s: &Stated| [s.duration, s.size, !s.sync as u32 * 0x1_0000, s.shift as u32];
            let rows: Vec<u32> = track.samples.iter().flat_map(row).collect();
            let traf = |size: u32| {
                let run = words(&[&[12, size + 8], &rows[..]].concat());
                let tfdt = full(b"tfdt", 0, 0, &words(&[time]));
                let parts = [full(b"tfhd", 0, 0x2_0000, &words(&[1])), tfdt, full(b"trun", 0, 0xF01, &run)];
                vec![boxed(b"traf", &parts.concat())]
            };
            let start = initialization(&[TestTrack { samples: Vec::new(), ..track.clone() }], &[[1, 0, 0, 0]]);
            map_of(&[start, moof(traf), boxed(b"mdat", &track.data())].concat()).tracks.remove(0).times.unwrap()
        };
        assert_eq!(of(0, vec![(0, 1024, NORMAL)]), ["0.000000", "0.133333", "0.266667"]);
        // A recording whose clock had already run for an hour.
        assert_eq!(of(3600 * 15360, Vec::new()), ["0.000000", "0.133333", "0.266667"]);
    }

    #[test]
    fn both_ways_agree_if_times_have_to_be_rounded() {
        // The least common multiple of the timescales is beyond the clock.
        let track = |timescale, edits| TestTrack { timescale, edits, ..video(40) };
        let tracks = [4294967291, 4294967279, 4294967231].map(|t| track(t, vec![(7, 1500, NORMAL), (0, 700, NORMAL)]));
        assert_eq!(map_of(&progressive(&tracks)).tracks.len(), 3);
    }
}
