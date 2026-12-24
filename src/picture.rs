//! The pictures of an H.264 track in an MP4 or MOV file: which track is meant,
//! which samples a decoder needs for a picture, and in which form it takes
//! them. The rules are those of the frame specification, §3 and §4.4.

use crate::h264::{AccessUnitIn, Config};
use crate::input::Input;
use crate::movie::{u16_at, Movie, Sample, Timeline, Track};
use crate::probe::{kind, Kind};
use crate::{corrupt, parse_boxes_full, unsupported, PErr, R};
use std::ops::Range;

/// Read the movie `input` and find its video track `number`, counted from 1.
/// Returns the index of the track among all tracks.
pub fn open(input: Input, number: u64) -> R<(Movie, usize)> {
    if !matches!(kind(&input)?, Kind::Movie) {
        return Err(unsupported("unsupported_format", "the file is not an MP4 or MOV file"));
    }
    let movie = Movie::read_input(input)?;
    let videos: Vec<usize> = (0..movie.tracks.len()).filter(|&i| movie.tracks[i].kind == "video").collect();
    if videos.is_empty() {
        return Err(unsupported("no_video_track", "the file has no video track"));
    }
    match (1..).zip(&videos).find(|v| v.0 == number) {
        Some((_, &index)) => Ok((movie, index)),
        None => {
            let message = format!("the file has no video track {number}, but {}", videos.len());
            Err(PErr::new("invalid_argument", "track_out_of_range", &message))
        }
    }
}

/// When the movie shows the pictures of the track `index`.
pub fn timeline(movie: &Movie, index: usize) -> R<Timeline<'_>> {
    if movie.tracks[index].changes_speed() {
        return Err(unsupported("unsupported_edit_list", "the edit list plays a part of the track at another speed"));
    }
    Ok(movie.timeline(index, movie.clock))
}

/// The error for a timeline without a picture.
pub fn nothing_shown() -> PErr {
    unsupported("no_samples", "the movie shows no picture of the track")
}

/// The configuration of the decoder that the sample entry of the sample
/// `sample` of `track` states.
pub fn configuration(movie: &Movie, track: &Track, sample: usize) -> R<Config> {
    let mut samples = track.samples.range(sample..sample + 1);
    let Some((typ, place)) = samples.next().and_then(|s| track.entries.get(s.entry as usize)) else {
        return Err(corrupt("invalid_header", "a sample uses a sample entry that does not exist"));
    };
    if typ != b"avc1" {
        return Err(unsupported("unsupported_codec", "the pictures are not H.264 in the form avc1"));
    }
    let entry = &movie.moov[place.clone()];
    // The fields of a sample entry for video end there.
    let boxes = if entry.len() > 86 { parse_boxes_full(entry, 86, entry.len())? } else { Vec::new() };
    match boxes.iter().find(|b| &b.typ == b"avcC") {
        Some(b) => read_configuration(&entry[b.body_start..b.end]),
        None => Err(corrupt("missing_required_box", "the sample entry has no avcC box")),
    }
}

fn read_configuration(d: &[u8]) -> R<Config> {
    let short = || corrupt("truncated", "the avcC box ends inside a field");
    if d.len() < 6 {
        return Err(short());
    }
    if d[0] != 1 {
        return Err(corrupt("invalid_header", "the avcC box has an unknown version"));
    }
    let nal_length_size = (d[4] & 3) as usize + 1;
    if nal_length_size == 3 {
        return Err(corrupt("invalid_header", "the avcC box states a length field of three bytes"));
    }
    let take = |at: &mut usize, count: u8| -> R<Vec<Vec<u8>>> {
        let mut sets = Vec::new();
        for _ in 0..count {
            let start = *at + 2;
            let end = start + u16_at(d, *at).ok_or_else(short)? as usize;
            sets.push(d.get(start..end).ok_or_else(short)?.to_vec());
            *at = end;
        }
        Ok(sets)
    };
    let missing = |what| Err(corrupt("missing_required_box", &format!("the avcC box has no {what} parameter set")));
    let mut at = 6;
    let sps = take(&mut at, d[5] & 0x1F)?;
    if sps.is_empty() {
        return missing("sequence");
    }
    let count = *d.get(at).ok_or_else(short)?;
    at += 1;
    let pps = take(&mut at, count)?;
    if pps.is_empty() {
        return missing("picture");
    }
    Ok(Config { sps, pps, nal_length_size })
}

/// The NAL unit whose length field stands at `at` in a sample of `size` bytes.
/// The field has `width` bytes and states `length`. `None` if the unit is empty
/// or does not end within the sample. Else the unit lies directly behind its
/// field and has at least one byte, so that whoever goes from the end of a unit
/// to the next one gets to the end of the sample.
fn unit(at: u64, width: u64, length: u32, size: u32) -> Option<Range<u64>> {
    let start = at + width;
    let end = start + length as u64;
    (length > 0 && end <= size as u64).then_some(start..end)
}

/// Pass the first byte of each NAL unit of `sample` to `visit`, up to a damaged
/// unit. Returns whether the sample consists of whole units. Little more than
/// these bytes is read.
fn first_bytes(movie: &Movie, sample: &Sample, nal_length_size: usize, mut visit: impl FnMut(u8)) -> R<bool> {
    let (width, size) = (nal_length_size as u64, sample.size as u64);
    // The part of the sample that was read last, and where it lies.
    let (mut window, mut loaded) = ([0; 512], 0..0);
    let mut at = 0;
    while at < size {
        // The length field and the first byte of the unit.
        let head = at + width + 1;
        if head > size {
            return Ok(false);
        }
        if head > loaded.end {
            loaded = at..size.min(at + window.len() as u64);
            movie.read(sample.offset + at, &mut window[..(loaded.end - at) as usize])?;
        }
        let (field, unit_bytes) = window[(at - loaded.start) as usize..].split_at(nal_length_size);
        let length = field.iter().fold(0, |length, &b| length << 8 | b as u32);
        let Some(unit) = unit(at, width, length, sample.size) else { return Ok(false) };
        visit(unit_bytes[0]);
        at = unit.end;
    }
    Ok(true)
}

/// What the NAL units of a sample say about decoding.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Content {
    /// It contains an IDR picture, so that decoding can begin with it.
    pub idr: bool,
    /// Another picture can refer to it, or it has a parameter set. Also if it
    /// cannot be divided into NAL units, so that the decoder reports it.
    pub is_needed: bool,
}

/// Look at the NAL units of `sample`. What follows a damaged one does not
/// count.
pub fn content(movie: &Movie, sample: &Sample, nal_length_size: usize) -> R<Content> {
    let mut content = Content::default();
    let is_whole = first_bytes(movie, sample, nal_length_size, |first| {
        let (reference, typ) = (first >> 5 & 3, first & 0x1F);
        content.idr |= typ == 5;
        content.is_needed |= reference > 0 || matches!(typ, 7 | 8);
    })?;
    content.is_needed |= !is_whole;
    Ok(content)
}

/// The samples that a decoder needs for the picture in the sample `last` of
/// `track`, in decoding order. They all use the same sample entry. The first
/// one has an IDR picture, unless there is none in front.
pub fn samples_for(movie: &Movie, track: &Track, last: usize, nal_length_size: usize) -> R<Vec<Sample>> {
    let (mut lowest, mut end) = (0, 0);
    for &(count, _) in track.samples.entries().runs() {
        (lowest, end) = (end, end + count as usize);
        if last < end {
            break;
        }
    }
    let mut needed = Vec::new();
    // Backwards, in parts that become longer.
    let (mut end, mut length) = (last + 1, 64);
    while end > lowest {
        let start = end.saturating_sub(length).max(lowest);
        let part: Vec<Sample> = track.samples.range(start..end).collect();
        for (index, sample) in (start..end).zip(part).rev() {
            let content = content(movie, &sample, nal_length_size)?;
            if content.is_needed || content.idr || index == last || index == lowest {
                needed.push(sample);
            }
            if content.idr {
                needed.reverse();
                return Ok(needed);
            }
        }
        (end, length) = (start, 2 * length);
    }
    needed.reverse();
    Ok(needed)
}

/// `sample` as an access unit for the decoder.
pub fn access_unit(movie: &Movie, sample: &Sample) -> R<AccessUnitIn> {
    let mut data = vec![0; sample.size as usize];
    movie.read(sample.offset, &mut data)?;
    Ok(AccessUnitIn { data, pts: sample.composition(), dts: sample.time })
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// All samples, all positions within them and all length fields.
    #[kani::proof]
    fn a_unit_lies_behind_its_length_field_and_within_the_sample() {
        let (at, width): (u64, u64) = (kani::any(), kani::any());
        let (length, size): (u32, u32) = (kani::any(), kani::any());
        kani::assume(at <= size as u64 && width <= 4);
        let left = size as u64 - at;
        match unit(at, width, length, size) {
            Some(unit) => {
                assert!(unit.start - at == width && unit.end - unit.start == length as u64);
                assert!(unit.start < unit.end && unit.end <= size as u64);
            }
            None => assert!(length == 0 || length as u64 + width > left),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_files::*;

    fn read(content: &[u8], number: u64) -> R<(Movie, usize)> {
        open(Input::open(TestFile::new(content).path())?, number)
    }

    fn code<T>(result: R<T>) -> String {
        result.err().map(|e| format!("{}/{}", e.category, e.code)).unwrap_or_default()
    }

    /// NAL units that begin with these bytes and have `length` bytes each.
    fn units(first: &[u8], length: usize) -> Vec<u8> {
        let unit = |&b: &u8| [&(length as u32).to_be_bytes()[..], &[b], &vec![0; length - 1]].concat();
        first.iter().flat_map(unit).collect()
    }

    /// A track with these samples.
    fn track(units: &[Vec<u8>]) -> TestTrack {
        let samples = pictures(units.len()).into_iter().zip(units);
        let samples = samples.map(|(s, unit)| Stated { size: unit.len() as u32, ..s }).collect();
        TestTrack { samples, units: units.to_vec(), edits: Vec::new(), ..video(0) }
    }

    #[test]
    fn the_track_is_chosen_among_those_with_video() {
        let two = progressive(&[video(4), sound(3), video(8)]);
        let found = |number| read(&two, number).map(|(movie, index)| (index, movie.tracks[index].samples.count()));
        assert_eq!([found(1).ok(), found(2).ok()], [Some((0, 4)), Some((2, 8))]);
        for number in [0, 3, u64::MAX] {
            assert_eq!(code(found(number)), "invalid_argument/track_out_of_range");
        }
        assert_eq!(code(read(&progressive(&[sound(3)]), 1)), "unsupported_format/no_video_track");
        let wav = [&b"RIFF\x24\0\0\0WAVEfmt \x10\0\0\0"[..], &[0; 24]].concat();
        assert_eq!(code(read(&wav, 1)), "unsupported_format/unsupported_format");
    }

    #[test]
    fn a_part_at_another_speed_is_refused() {
        let shown = |edits| {
            let (movie, index) = read(&progressive(&[TestTrack { edits, ..video(4) }]), 1).unwrap();
            timeline(&movie, index).map(|line| line.shown().count()).map_err(|e| e.code)
        };
        assert_eq!(shown(video(4).edits), Ok(4));
        assert_eq!(shown(vec![(48000, -1, NORMAL)]), Ok(0));
        let refused = Err("unsupported_edit_list".to_string());
        assert_eq!(shown(vec![(48000, -1, NORMAL), (1600, 1024, 2 * NORMAL)]), refused);
    }

    #[test]
    fn the_configuration_is_that_of_the_sample_entry() {
        let entries = vec![avc1(&SPS, &PPS), avc1(&PPS, &SPS)];
        let good = progressive(&[TestTrack { entries, second_from: 2, ..video(4) }]);
        let state = |content: &[u8], sample| {
            let (movie, index) = read(content, 1).unwrap();
            configuration(&movie, &movie.tracks[index], sample).map(|c| (c.sps, c.pps, c.nal_length_size))
        };
        assert_eq!(state(&good, 1).ok(), Some((vec![SPS.to_vec()], vec![PPS.to_vec()], 4)));
        assert_eq!(state(&good, 2).ok(), Some((vec![PPS.to_vec()], vec![SPS.to_vec()], 4)));

        let one = progressive(&[video(4)]);
        // The type of the sample entry lies 90 bytes in front of the record.
        let record = inside(&one, b"avcC");
        let changed = |at: usize, value: &[u8]| {
            let mut content = one.clone();
            content[at..at + value.len()].copy_from_slice(value);
            code(state(&content, 0))
        };
        assert_eq!(changed(record - 90, b"avc3"), "unsupported_format/unsupported_codec");
        assert_eq!(changed(record - 4, b"free"), "corrupt_file/missing_required_box");
        assert_eq!(changed(record - 8, &[0, 0, 1, 0]), "corrupt_file/truncated");
        assert_eq!(changed(record, &[2]), "corrupt_file/invalid_header");
        assert_eq!(changed(record + 4, &[0xFE]), "corrupt_file/invalid_header");
        assert_eq!(changed(record + 5, &[0xE0]), "corrupt_file/missing_required_box");
        // The lengths of the two sets, and their numbers.
        assert_eq!(changed(record + 6, &[1, 0]), "corrupt_file/truncated");
        assert_eq!(changed(record + 8 + SPS.len() + 1, &[0, 5]), "corrupt_file/truncated");
        assert_eq!(changed(record + 8 + SPS.len(), &[2]), "corrupt_file/truncated");
        assert_eq!(changed(record + 8 + SPS.len(), &[0]), "corrupt_file/missing_required_box");
        for length in 0..6 {
            assert_eq!(code(read_configuration(&[1, 66, 0, 30, 0xFF, 0xE1][..length])), "corrupt_file/truncated");
        }
    }

    #[test]
    fn a_sample_says_whether_decoding_can_begin_and_whether_it_is_needed() {
        let of = |sample: Vec<u8>| {
            let (movie, _) = read(&progressive(&[track(&[units(&[0x65], 9), sample])]), 1).unwrap();
            let second = movie.tracks[0].samples.range(1..2).next().unwrap();
            let Content { idr, is_needed } = content(&movie, &second, 4).unwrap();
            (idr, is_needed)
        };
        assert_eq!(of(units(&[0x65], 9)), (true, true));
        assert_eq!(of(units(&[0x41], 9)), (false, true));
        assert_eq!(of(units(&[0x01], 9)), (false, false));
        // An access unit delimiter and SEI, then two slices. Only the last unit
        // counts, wherever it lies.
        for length in [1, 2, 9, 505, 506, 507, 508, 509, 510, 2000] {
            assert_eq!(of(units(&[0x09, 0x06, 0x01, 0x01], length)), (false, false), "{length}");
            assert_eq!(of(units(&[0x09, 0x06, 0x01, 0x21], length)), (false, true), "{length}");
            assert_eq!(of(units(&[0x09, 0x06, 0x01, 0x65], length)), (true, true), "{length}");
        }
        // Parameter sets, also if they wrongly state that nothing needs them.
        assert_eq!([of(units(&[0x07, 1], 9)), of(units(&[0x08, 1], 9))], [(false, true); 2]);
        assert_eq!(of(Vec::new()), (false, false));
        // Damaged: an empty unit, a unit that is too long, and the rest of a
        // length field. The IDR picture behind the first two does not count.
        assert_eq!(of([units(&[1], 9), vec![0; 4], units(&[0x65], 9)].concat()), (false, true));
        assert_eq!(of([units(&[1], 9), vec![0, 0, 0, 14], units(&[0x65], 9)].concat()), (false, true));
        assert_eq!(of([units(&[0x65], 9), vec![0, 0, 0, 14], units(&[1], 9)].concat()), (true, true));
        assert_eq!(of([units(&[1], 9), vec![0, 0, 0, 13], units(&[0x65], 9)].concat()), (false, false));
        for rest in 1..=4 {
            assert_eq!(of([units(&[1], 9), vec![0, 0, 0, 1][..rest].to_vec()].concat()), (false, true));
        }
    }

    #[test]
    fn length_fields_can_be_shorter() {
        for width in [1, 2] {
            let unit = |first: u8| [&[0, 3][2 - width..], &[first, 0, 0]].concat();
            let sample = [unit(0x01), unit(0x65)].concat();
            let (movie, _) = read(&progressive(&[track(&[sample])]), 1).unwrap();
            let first = movie.tracks[0].samples.iter().next().unwrap();
            assert_eq!(content(&movie, &first, width).unwrap(), Content { idr: true, is_needed: true });
        }
    }

    /// The samples are named by their first byte and number.
    #[test]
    fn decoding_begins_at_the_nearest_idr_picture_and_leaves_out_what_nothing_refers_to() {
        let needed = |track: TestTrack, last: usize| -> Vec<usize> {
            let (movie, _) = read(&progressive(&[track]), 1).unwrap();
            let track = &movie.tracks[0];
            let samples = samples_for(&movie, track, last, 4).unwrap();
            samples.iter().map(|n| track.samples.iter().position(|s| s == *n).unwrap()).collect()
        };
        let of = |first: &[u8]| track(&first.iter().map(|&b| units(&[b], 9)).collect::<Vec<_>>());
        // I P b b P b I(not IDR) b IDR b
        let stream = [0x65, 0x41, 0x01, 0x01, 0x41, 0x01, 0x41, 0x01, 0x65, 0x01];
        let expected: [&[usize]; 10] = [
            &[0], &[0, 1], &[0, 1, 2], &[0, 1, 3], &[0, 1, 4], &[0, 1, 4, 5], &[0, 1, 4, 6], &[0, 1, 4, 6, 7], &[8], &[8, 9],
        ];
        for (last, expected) in expected.iter().enumerate() {
            assert_eq!(needed(of(&stream), last), *expected);
        }
        // The first sample stays, so that the decoder says what it lacks.
        assert_eq!(needed(of(&[0x01, 0x01, 0x41, 0x01, 0x01]), 4), [0, 2, 4]);
        // A new sample entry begins at sample 2.
        let two = |first: &[u8]| TestTrack { entries: vec![avc1(&SPS, &PPS); 2], second_from: 2, ..of(first) };
        assert_eq!(needed(two(&[0x65, 0x41, 0x41, 0x01, 0x41]), 4), [2, 4]);
        assert_eq!(needed(two(&[0x65, 0x41, 0x65, 0x01, 0x41]), 4), [2, 4]);
        assert_eq!(needed(two(&[0x65, 0x41, 0x65, 0x01, 0x41]), 1), [0, 1]);

        // Farther away than the parts in which the samples are read.
        for distance in [62, 63, 64, 65, 191, 192, 193, 500] {
            let mut stream = vec![0x01; 10 + distance + 1];
            (stream[3], stream[10], stream[11]) = (0x65, 0x65, 0x41);
            let last = 10 + distance;
            assert_eq!(needed(of(&stream), last), [10, 11, last], "{distance}");
        }
    }

    #[test]
    fn an_access_unit_has_the_bytes_and_times_of_its_sample() {
        let (movie, _) = read(&progressive(&[video(4)]), 1).unwrap();
        let stated = video(4);
        for (i, sample) in movie.tracks[0].samples.iter().enumerate() {
            let unit = access_unit(&movie, &sample).unwrap();
            let time = 512 * i as i64;
            assert_eq!((unit.data, unit.dts), (stated.payload(i), time));
            assert_eq!(unit.pts, time + stated.samples[i].shift as i64);
        }
    }
}
