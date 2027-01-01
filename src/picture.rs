//! The pictures of an H.264 or HEVC track in an MP4 or MOV file: which track is meant,
//! which samples a decoder needs for a picture, and in which form it takes
//! them. The rules are those of the frame specification, §3 and §4.4.

use crate::h264::{self, AccessUnitIn, Stated};
use crate::input::Input;
use crate::movie::{u16_at, Movie, Sample, Timeline, Track};
use crate::probe::{kind, Kind};
use crate::video::{self, Config, HevcConfig};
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
    let name = match typ {
        b"avc1" => b"avcC",
        b"hvc1" | b"hev1" => b"hvcC",
        _ => return Err(unsupported("unsupported_codec", "the pictures are neither H.264 in the form avc1 nor HEVC in the form hvc1 or hev1")),
    };
    let entry = &movie.moov[place.clone()];
    // The fields of a sample entry for video end there.
    let boxes = if entry.len() > 86 { parse_boxes_full(entry, 86, entry.len())? } else { Vec::new() };
    let message = || format!("the sample entry has no {} box", String::from_utf8_lossy(name));
    let b = boxes.iter().find(|b| &b.typ == name).ok_or_else(|| corrupt("missing_required_box", &message()))?;
    let record = &entry[b.body_start..b.end];
    match name {
        b"avcC" => read_configuration(record).map(Config::H264),
        _ => {
            let record = read_hevc_configuration(record)?;
            // The last byte in use of the configuration of Dolby Vision says for what other
            // system the pictures can be taken. Those for none have colours that the stream
            // itself does not describe.
            let dolby = boxes.iter().find(|b| matches!(&b.typ, b"dvcC" | b"dvvC" | b"dvwC"));
            if dolby.is_some_and(|b| entry[b.body_start..b.end].get(4).is_none_or(|byte| byte >> 4 == 0)) {
                return Err(unsupported("unsupported_format", "the pictures are for Dolby Vision alone, and have colours of its own"));
            }
            Ok(Config::Hevc(record))
        }
    }
}

/// ISO/IEC 14496-15, `HEVCDecoderConfigurationRecord`.
fn read_hevc_configuration(d: &[u8]) -> R<HevcConfig> {
    let short = || corrupt("truncated", "the hvcC box ends inside a field");
    let (head, mut rest) = d.split_at_checked(23).ok_or_else(short)?;
    if head[0] != 1 {
        return Err(corrupt("invalid_header", "the hvcC box has an unknown version"));
    }
    let nal_length_size = (head[21] & 3) as usize + 1;
    if nal_length_size == 3 {
        return Err(corrupt("invalid_header", "the hvcC box states a length field of three bytes"));
    }
    let mut units = Vec::new();
    for _ in 0..head[22] {
        let (array, behind) = rest.split_at_checked(3).ok_or_else(short)?;
        rest = behind;
        for _ in 0..u16::from_be_bytes([array[1], array[2]]) {
            let (length, behind) = rest.split_at_checked(2).ok_or_else(short)?;
            let (unit, behind) = behind.split_at_checked(u16::from_be_bytes([length[0], length[1]]) as usize).ok_or_else(short)?;
            if unit.len() < 2 || unit[0] >> 1 & 63 != array[0] & 63 {
                return Err(corrupt("invalid_header", "the hvcC box states another type than a NAL unit has"));
            }
            units.push(unit.to_vec());
            rest = behind;
        }
    }
    Ok(HevcConfig { units, nal_length_size })
}

fn read_configuration(d: &[u8]) -> R<h264::Config> {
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
    Ok(h264::Config { sps, pps, nal_length_size })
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

/// Pass the first two bytes of each NAL unit of `sample` to `visit`, up to a damaged
/// unit. The second one is 0 if there is none. Returns whether the sample consists of
/// whole units. Little more than these bytes is read.
fn first_bytes(movie: &Movie, sample: &Sample, nal_length_size: usize, mut visit: impl FnMut([u8; 2])) -> R<bool> {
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
        if (head + 1).min(size) > loaded.end {
            loaded = at..size.min(at + window.len() as u64);
            movie.read(sample.offset + at, &mut window[..(loaded.end - at) as usize])?;
        }
        let (field, unit_bytes) = window[(at - loaded.start) as usize..(loaded.end - loaded.start) as usize].split_at(nal_length_size);
        let length = field.iter().fold(0, |length, &b| length << 8 | b as u32);
        let Some(unit) = unit(at, width, length, sample.size) else { return Ok(false) };
        visit([unit_bytes[0], if length > 1 { unit_bytes[1] } else { 0 }]);
        at = unit.end;
    }
    Ok(true)
}

/// What the NAL units of a sample say about decoding.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Content {
    /// It contains a picture with which decoding can begin, and which no picture behind it
    /// looks past: an IDR picture, or a BLA picture of HEVC.
    pub idr: bool,
    /// The same, but pictures with `looks_back` can follow: a CRA picture of HEVC.
    pub is_open: bool,
    /// A picture that may refer to those in front of the key picture that it follows (RASL).
    pub looks_back: bool,
    /// Another picture can refer to it, or it has a parameter set. Also if it
    /// cannot be divided into NAL units, so that the decoder reports it.
    pub is_needed: bool,
}

/// How the NAL units of a track are to be read.
#[derive(Debug, Clone, Copy)]
pub struct Units {
    nal_length_size: usize,
    /// The number of layers in time, if it is HEVC.
    temporal_layers: Option<u32>,
}

impl Units {
    pub fn of(config: &Config) -> R<Units> {
        let temporal_layers = match config {
            Config::H264(_) => None,
            Config::Hevc(config) => Some(config.temporal_layers()?),
        };
        Ok(Units { nal_length_size: config.nal_length_size(), temporal_layers })
    }
}

/// Look at the NAL units of `sample`. What follows a damaged one does not
/// count.
pub fn content(movie: &Movie, sample: &Sample, units: Units) -> R<Content> {
    let mut content = Content::default();
    let is_whole = first_bytes(movie, sample, units.nal_length_size, |[first, second]| match units.temporal_layers {
        None => {
            let (reference, typ) = (first >> 5 & 3, first & 0x1F);
            content.idr |= typ == 5;
            content.is_needed |= reference > 0 || matches!(typ, 7 | 8);
        }
        // Units of other layers are not decoded.
        Some(_) if first & 1 > 0 || second >> 3 > 0 => {}
        Some(layers) => {
            let (typ, layer) = (first >> 1 & 63, second & 7);
            content.idr |= matches!(typ, 16..=20);
            content.is_open |= typ == 21;
            content.looks_back |= matches!(typ, 8 | 9);
            // To the other pictures nothing of the same layer in time refers, and above the
            // highest one there is none (H.265 §7.4.2.2).
            // The end of a sequence (36 and 37) changes what follows.
            content.is_needed |= matches!(typ, 1 | 3 | 5 | 7 | 9 | 16..=21 | 32..=34 | 36 | 37) || typ <= 14 && layer as u32 != layers;
        }
    })?;
    content.is_needed |= !is_whole;
    Ok(content)
}

/// What the parameter sets state about the pictures of the sample `sample`. `None` if they
/// do not agree. HEVC can have them in the samples alone.
pub fn stated(movie: &Movie, track: &Track, sample: usize) -> R<Option<Stated>> {
    let config = configuration(movie, track, sample)?;
    let Config::Hevc(HevcConfig { ref units, nal_length_size }) = config else { return config.stated() };
    if units.iter().any(|unit| video::is_sequence_set(unit)) {
        return config.stated();
    }
    let first = samples_for(movie, track, sample, Units::of(&config)?)?.into_iter().next();
    let first = first.map(|(_, sample)| access_unit(movie, &sample)).transpose()?;
    let units = first.map_or(Ok(Vec::new()), |first| video::split(&first.data, nal_length_size).map(|units| units.into_iter().map(Vec::from).collect()))?;
    let config = HevcConfig { units, nal_length_size };
    if !config.units.iter().any(|unit| video::is_sequence_set(unit)) {
        return Err(corrupt("invalid_header", "neither the hvcC box nor the key picture has a sequence parameter set"));
    }
    Config::Hevc(config).stated()
}

/// The samples that a decoder needs for the picture in the sample `last` of
/// `track`, in decoding order, with their numbers. They all use the same sample entry. The first
/// one has a picture with which decoding can begin, unless there is none in front.
pub fn samples_for(movie: &Movie, track: &Track, last: usize, units: Units) -> R<Vec<(usize, Sample)>> {
    let (mut lowest, mut end) = (0, 0);
    for &(count, _) in track.samples.entries().runs() {
        (lowest, end) = (end, end + count as usize);
        if last < end {
            break;
        }
    }
    let mut needed = Vec::new();
    // Whether `last` needs what stands in front of the next open key picture.
    let mut looks_back = false;
    // Backwards, in parts that become longer.
    let (mut end, mut length) = (last + 1, 64);
    while end > lowest {
        let start = end.saturating_sub(length).max(lowest);
        let part: Vec<Sample> = track.samples.range(start..end).collect();
        for (index, sample) in (start..end).zip(part).rev() {
            let content = content(movie, &sample, units)?;
            if index == last {
                looks_back = content.looks_back;
            }
            if content.is_needed || content.idr || index == last || index == lowest {
                needed.push((index, sample));
            }
            if content.idr || content.is_open && !looks_back {
                needed.reverse();
                return Ok(needed);
            }
            looks_back &= !content.is_open;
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
    use crate::test_files::Stated;

    fn read(content: &[u8], number: u64) -> R<(Movie, usize)> {
        open(Input::open(TestFile::new(content).path())?, number)
    }

    const AVC: Units = Units { nal_length_size: 4, temporal_layers: None };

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
            match configuration(&movie, &movie.tracks[index], sample)? {
                Config::H264(c) => Ok((c.sps, c.pps, c.nal_length_size)),
                Config::Hevc(_) => panic!("HEVC"),
            }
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
            let Content { idr, is_needed, .. } = content(&movie, &second, AVC).unwrap();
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
            let units = Units { nal_length_size: width, temporal_layers: None };
            assert_eq!(content(&movie, &first, units).unwrap(), Content { idr: true, is_needed: true, ..Default::default() });
        }
    }

    /// The samples are named by their first byte and number.
    #[test]
    fn decoding_begins_at_the_nearest_idr_picture_and_leaves_out_what_nothing_refers_to() {
        let needed = |track: TestTrack, last: usize| -> Vec<usize> {
            let (movie, _) = read(&progressive(&[track]), 1).unwrap();
            let track = &movie.tracks[0];
            let samples: Vec<Sample> = samples_for(&movie, track, last, AVC).unwrap().into_iter().map(|s| s.1).collect();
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

    /// A NAL unit of HEVC: its type and its layer in time, counted from 1.
    fn hevc_unit(typ: u8, layer: u8) -> Vec<u8> {
        [&9u32.to_be_bytes()[..], &[typ << 1, layer], &[1; 7]].concat()
    }

    #[test]
    fn hevc_pictures_say_where_decoding_can_begin_and_what_is_needed() {
        let units = Units { nal_length_size: 4, temporal_layers: Some(2) };
        let of = |sample: Vec<u8>| {
            let (movie, _) = read(&progressive(&[track(&[hevc_unit(19, 1), sample])]), 1).unwrap();
            let second = movie.tracks[0].samples.range(1..2).next().unwrap();
            let Content { idr, is_open, looks_back, is_needed } = content(&movie, &second, units).unwrap();
            [idr, is_open, looks_back, is_needed].map(|is| is as u8)
        };
        for typ in 16..=20 {
            assert_eq!(of(hevc_unit(typ, 1)), [1, 0, 0, 1], "{typ}");
        }
        assert_eq!(of(hevc_unit(21, 1)), [0, 1, 0, 1]);
        assert_eq!([of(hevc_unit(8, 2)), of(hevc_unit(9, 2))], [[0, 0, 1, 0], [0, 0, 1, 1]]);
        // Nothing refers to the even types of the highest layer in time.
        assert_eq!([0, 2, 4, 6].map(|typ| of(hevc_unit(typ, 2))[3]), [0; 4]);
        assert_eq!([0, 2, 4, 6].map(|typ| of(hevc_unit(typ, 1))[3]), [1; 4]);
        assert_eq!([1, 3, 5, 7, 32, 33, 34].map(|typ| of(hevc_unit(typ, 2))[3]), [1; 7]);
        assert_eq!([36, 37].map(|typ| of([hevc_unit(0, 2), hevc_unit(typ, 1)].concat())), [[0, 0, 0, 1]; 2]);
        // Messages and delimiters do not count, nor does another view of the scene.
        assert_eq!([35, 39, 40].map(|typ| of(hevc_unit(typ, 1))), [[0; 4]; 3]);
        let mut other = hevc_unit(19, 1);
        other[5] |= 1 << 3;
        assert_eq!(of([hevc_unit(0, 2), other.clone()].concat()), [0; 4]);
        other[4..6].copy_from_slice(&[19 << 1 | 1, 1]);
        assert_eq!(of([hevc_unit(0, 2), other].concat()), [0; 4]);
        // A unit without a second byte, and one that is cut off.
        assert_eq!(of(vec![0, 0, 0, 1, 2]), [0, 0, 0, 1]);
        assert_eq!(of(hevc_unit(0, 2)[..12].to_vec()), [0, 0, 0, 1]);
    }

    /// Key pictures with which decoding can begin although pictures behind them look
    /// back (CRA), and those pictures (RASL).
    #[test]
    fn decoding_begins_at_the_key_picture_that_has_everything() {
        let units = Units { nal_length_size: 4, temporal_layers: Some(1) };
        // IDR P CRA RASL RASL(nothing refers to it) P CRA P
        let stream: Vec<Vec<u8>> = [19, 1, 21, 9, 8, 1, 21, 1].iter().map(|&typ| hevc_unit(typ, 1)).collect();
        let (movie, _) = read(&progressive(&[track(&stream)]), 1).unwrap();
        let track = &movie.tracks[0];
        let needed = |last| -> Vec<usize> {
            let samples: Vec<Sample> = samples_for(&movie, track, last, units).unwrap().into_iter().map(|s| s.1).collect();
            samples.iter().map(|n| track.samples.iter().position(|s| s == *n).unwrap()).collect()
        };
        let expected: [&[usize]; 8] = [&[0], &[0, 1], &[2], &[0, 1, 2, 3], &[0, 1, 2, 3, 4], &[2, 3, 5], &[6], &[6, 7]];
        for (last, expected) in expected.iter().enumerate() {
            assert_eq!(needed(last), *expected, "{last}");
        }
    }

    /// 64x48 pictures in one layer in time.
    const HEVC_SET: &[u8] = &[
        0x42, 0x01, 0x01, 0x04, 0x08, 0x00, 0x00, 0x03, 0x00, 0x9F, 0xA8, 0x00, 0x00, 0x03, 0x00, 0x00, 0x1E, 0xA0, 0x20, 0x83,
        0x16, 0x5B, 0xAB, 0x93, 0x2B, 0xC0, 0x5A, 0x02, 0x00, 0x00, 0x03, 0x00, 0x02, 0x00, 0x00, 0x03, 0x00, 0x32, 0x10,
    ];

    /// A sample entry with these units in its hvcC box, and more boxes.
    fn hvc1(units: &[&[u8]], more: &[u8]) -> Vec<u8> {
        let arrays: Vec<u8> = units.iter().flat_map(|unit| [&[unit[0] >> 1, 0, 1, 0, unit.len() as u8], *unit].concat()).collect();
        let record = [&[1][..], &[0; 20], &[0xF3, units.len() as u8], &arrays].concat();
        boxed(b"hvc1", &[&[0; 78][..], &boxed(b"hvcC", &record), more].concat())
    }

    #[test]
    fn the_highest_layer_in_time_comes_from_the_parameter_set() {
        let entries = vec![hvc1(&[HEVC_SET], &[])];
        let (movie, _) = read(&progressive(&[TestTrack { entries, ..track(&[hevc_unit(19, 1), hevc_unit(0, 1), hevc_unit(1, 1)]) }]), 1).unwrap();
        let track = &movie.tracks[0];
        let units = Units::of(&configuration(&movie, track, 0).unwrap()).unwrap();
        assert_eq!(units.temporal_layers, Some(1));
        // Nothing refers to the second picture.
        let needed: Vec<usize> = samples_for(&movie, track, 2, units).unwrap().into_iter().map(|s| s.0).collect();
        assert_eq!(needed, [0, 2]);
    }

    #[test]
    fn the_parameter_sets_can_be_in_the_samples_alone() {
        let size = |entry: &[u8], first: Vec<u8>| {
            let content = progressive(&[TestTrack { entries: vec![entry.to_vec()], ..track(&[first, hevc_unit(1, 1)]) }]);
            let (movie, _) = read(&content, 1).unwrap();
            stated(&movie, &movie.tracks[0], 1).map(|stated| stated.map(|stated| (stated.width, stated.height))).map_err(|e| e.code)
        };
        let with_set = [&(HEVC_SET.len() as u32).to_be_bytes()[..], HEVC_SET, &hevc_unit(19, 1)].concat();
        assert_eq!(size(&hvc1(&[HEVC_SET], &[]), hevc_unit(19, 1)), Ok(Some((64, 48))));
        assert_eq!(size(&hvc1(&[], &[]), with_set), Ok(Some((64, 48))));
        assert_eq!(size(&hvc1(&[], &[]), hevc_unit(19, 1)), Err("invalid_header".to_string()));
    }

    #[test]
    fn pictures_for_dolby_vision_alone_are_refused() {
        let state = |typ, record: &[u8]| {
            let entries = vec![hvc1(&[HEVC_SET], &boxed(typ, record))];
            let (movie, _) = read(&progressive(&[TestTrack { entries, ..track(&[hevc_unit(19, 1)]) }]), 1).unwrap();
            code(configuration(&movie, &movie.tracks[0], 0))
        };
        // Profile 5 has no other form. Profile 8 is also HDR10 (1), SDR (2) or HLG (4).
        assert_eq!(state(b"dvcC", &[1, 0, 10, 53, 0, 0, 0, 0]), "unsupported_format/unsupported_format");
        for other in [1, 2, 4] {
            assert_eq!(state(b"dvvC", &[1, 0, 16, 53, other << 4, 0, 0, 0]), "");
        }
        assert_eq!(state(b"dvcC", &[1, 0, 16, 53]), "unsupported_format/unsupported_format");
    }

    #[test]
    fn the_hvcc_box_has_the_units_in_arrays() {
        let record = |arrays: &[u8]| [&[1][..], &[0; 20], &[0xF3], arrays].concat();
        let good = record(&[2, 32, 0, 1, 0, 3, 64, 1, 7, 0xA0 | 1, 0, 2, 0, 2, 66, 1, 0, 3, 66, 1, 9]);
        assert_eq!(read_hevc_configuration(&good).unwrap(), HevcConfig {
            units: vec![vec![64, 1, 7], vec![66, 1], vec![66, 1, 9]],
            nal_length_size: 4,
        });
        for length in 0..good.len() {
            assert_eq!(code(read_hevc_configuration(&good[..length])), "corrupt_file/truncated", "{length}");
        }
        let changed = |at: usize, value: u8| {
            let mut record = good.clone();
            record[at] = value;
            code(read_hevc_configuration(&record))
        };
        assert_eq!([changed(0, 0), changed(21, 0xF2), changed(23, 33)], ["corrupt_file/invalid_header"; 3]);
        assert_eq!(read_hevc_configuration(&record(&[0])).unwrap().units, Vec::<Vec<u8>>::new());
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
