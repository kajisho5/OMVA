//! Streams are put together packet by packet, so that each rule is tested with a
//! stream that nothing but the rule decides.

use super::*;
use crate::bits::BitWriter;
use crate::movie::Movie;
use crate::test_files::Random;

const PICTURES: usize = 0x100;
const SOUND: usize = 0x101;

/// Writes packets, and counts them for each PID.
#[derive(Default)]
struct Writer {
    packets: Vec<[u8; PACKET]>,
    counters: BTreeMap<usize, u8>,
}

impl Writer {
    /// Put `content` into packets. Bytes of the adaptation field fill the last one.
    fn put(&mut self, stream: usize, content: &[u8]) {
        let mut rest = content;
        while !rest.is_empty() {
            let count = rest.len().min(184);
            let counter = self.counters.entry(stream).or_insert(15);
            *counter = (*counter + 1) & 15;
            let is_start = (rest.len() == content.len()) as u8;
            let filled = (count < 184) as u8;
            let mut packet = vec![0x47, is_start << 6 | (stream >> 8) as u8, stream as u8, filled << 5 | 0x10 | *counter];
            if filled == 1 {
                packet.push((183 - count) as u8);
                packet.extend(&[&[0][..], &[0xFF; 184]].concat()[..183 - count]);
            }
            packet.extend(&rest[..count]);
            self.packets.push(packet.try_into().unwrap());
            rest = &rest[count..];
        }
    }

    /// A packet with nothing but a clock.
    fn clock(&mut self, stream: usize, clock: i64, flags: u8) {
        let mut packet = [0xFF; PACKET];
        let counter = self.counters.get(&stream).copied().unwrap_or(0);
        packet[..6].copy_from_slice(&[0x47, (stream >> 8) as u8, stream as u8, 0x20 | counter, 183, 0x10 | flags]);
        packet[6..12].copy_from_slice(&((clock as u64) << 15 | 0x7E00).to_be_bytes()[2..]);
        self.packets.push(packet);
    }

    fn tables(&mut self, streams: &[(u8, usize, &[u8])]) {
        self.put(0, &[&[0][..], &section(0, 1, &[0, 1, 0xF0, 0])].concat());
        self.put(0x1000, &[&[0][..], &program(streams)].concat());
    }

    fn pes(&mut self, stream: usize, time: Option<i64>, content: &[u8]) {
        self.put(stream, &pes(time, content, true));
    }

    fn file(&self) -> Vec<u8> {
        self.packets.concat()
    }

    /// With packets that mean nothing, as a file of fewer than five is not recognized.
    fn long_file(mut self) -> Vec<u8> {
        (0..5).for_each(|_| self.put(0x1FFF, &[0; 184]));
        self.file()
    }
}

/// A section in its long form, with its checksum.
fn section(kind: u8, number: u16, content: &[u8]) -> Vec<u8> {
    let length = content.len() + 9;
    let head = [kind, 0xB0 | (length >> 8) as u8, length as u8, (number >> 8) as u8, number as u8, 0xC1, 0, 0];
    let d = [&head[..], content].concat();
    [&d[..], &checksum(&d).to_be_bytes()].concat()
}

fn program(streams: &[(u8, usize, &[u8])]) -> Vec<u8> {
    let mut d = vec![0xE1, 0, 0xF0, 0];
    for (kind, stream, described) in streams {
        d.extend([*kind, 0xE0 | (stream >> 8) as u8, *stream as u8, 0xF0, described.len() as u8]);
        d.extend(*described);
    }
    section(2, 1, &d)
}

fn pes(time: Option<i64>, content: &[u8], is_stated: bool) -> Vec<u8> {
    let mut d = vec![0, 0, 1, 0xE0, 0, 0, 0x80, 0, 0];
    if let Some(t) = time {
        (d[7], d[8]) = (0x80, 5);
        d.extend([0x21 | (t >> 29) as u8 & 14, (t >> 22) as u8, (t >> 14) as u8 | 1, (t >> 7) as u8, (t << 1) as u8 | 1]);
    }
    let length = d.len() - 6 + content.len();
    if is_stated {
        d[4..6].copy_from_slice(&(length as u16).to_be_bytes());
    }
    [&d[..], content].concat()
}

/// A frame of layer III with 144 bytes, 1152 samples and 48 kHz.
fn mp3(content: u8) -> Vec<u8> {
    [&[0xFF, 0xFB, 0x34, 0xC0][..], &[content; 140]].concat()
}

/// A picture of MPEG-2 with 25 pictures a second: 1 for I, 2 for P, 3 for B. An I picture
/// has a sequence header in front of it.
fn mpeg2(kind: u8, order: u8, is_closed: bool, length: usize) -> Vec<u8> {
    let mut d = Vec::new();
    if kind == 1 {
        d.extend([0, 0, 1, 0xB3, 4, 0, 0x30, 0x13, 0xFF, 0xFF, 0xE0, 0x18, 0, 0, 1, 0xB5, 0x14, 0x8A, 0, 1, 0, 0]);
        d.extend([0, 0, 1, 0xB8, 0, 8, 0, (is_closed as u8) << 6]);
    }
    d.extend([0, 0, 1, 0, order >> 2, order << 6 | kind << 3 | 7, 0xFF, 0xF8]);
    d.extend([0, 0, 1, 0xB5, 0x8F, 0xFF, 0xF3, 0x41, 0x80]);
    d.extend([0, 0, 1, 1]);
    d.extend(vec![0x80 | order; length]);
    d
}

fn read_all(d: Vec<u8>) -> R<Movie> {
    Movie::read_input(d.into())
}

fn code(d: Vec<u8>) -> String {
    read_all(d).err().map(|e| e.code).unwrap_or_default()
}

fn contents(movie: &Movie, track: usize) -> Vec<Vec<u8>> {
    let read = |offset: u64, size: u32| {
        let mut bytes = vec![0; size as usize];
        movie.read(offset, &mut bytes).unwrap();
        bytes
    };
    movie.tracks[track].samples.iter().map(|sample| read(sample.offset, sample.size)).collect()
}

/// When each sample is played, in units of 1/90000 s, in the order of decoding.
fn times(movie: &Movie, track: usize) -> Vec<i64> {
    let own = &movie.tracks[track];
    let (mut start, mut from) = (0, 0);
    for edit in own.edits.iter().flatten() {
        match edit.media_time {
            -1 => start += edit.segment_duration as i64 * 90_000 / movie.timescale as i64,
            time => from = time,
        }
    }
    let scale = |time: i64| time * 90_000 / own.timescale as i64;
    own.samples.iter().map(|sample| start + scale(sample.composition()) - scale(from)).collect()
}

fn left_out(movie: &Movie) -> Vec<String> {
    movie.foreign.as_ref().unwrap().left_out.clone()
}

fn language(movie: &Movie, track: usize) -> String {
    let d = &movie.moov;
    let at = (4..d.len()).filter(|&at| d[at..].starts_with(b"mdhd")).nth(track).unwrap() + 4;
    let at = at + if d[at] == 0 { 20 } else { 32 };
    let packed = (d[at] as u16) << 8 | d[at + 1] as u16;
    [10, 5, 0].map(|shift| ((packed >> shift & 31) as u8 + 0x60) as char).iter().collect()
}

/// Five pictures, I P B B P as they are decoded, and sound that begins 900 ticks before.
fn usual(first: i64) -> Writer {
    let mut writer = Writer::default();
    writer.tables(&[(2, PICTURES, &[]), (3, SOUND, &[0x0A, 4, b'j', b'p', b'n', 0])]);
    writer.clock(PICTURES, first, 0);
    let pictures = [(1, 0), (2, 3), (3, 1), (3, 2), (2, 4)];
    for (number, (kind, order)) in pictures.into_iter().enumerate() {
        writer.pes(PICTURES, Some(first + 900 + order as i64 * 3600), &mpeg2(kind, order, true, 300 + number));
        writer.pes(SOUND, Some(first + 4320 * number as i64), &[mp3(2 * number as u8), mp3(2 * number as u8 + 1)].concat());
    }
    writer
}

#[test]
fn pictures_and_sound_come_with_their_times() {
    let movie = read_all(usual(5000).file()).unwrap();
    let names: Vec<&str> = movie.tracks.iter().map(|track| track.codec.as_str()).collect();
    assert_eq!((names, movie.format_name()), (vec!["mpeg2video", "mp3"], "mpegts"));
    assert_eq!(times(&movie, 0), [900, 900 + 3 * 3600, 900 + 3600, 900 + 2 * 3600, 900 + 4 * 3600]);
    assert_eq!(times(&movie, 1), (0..10).map(|number| number * 2160).collect::<Vec<_>>());
    assert_eq!(contents(&movie, 1), (0..10).map(mp3).collect::<Vec<_>>());
    let pictures = [(1, 0), (2, 3), (3, 1), (3, 2), (2, 4)].into_iter().enumerate();
    let pictures: Vec<_> = pictures.map(|(number, (kind, order))| mpeg2(kind, order, true, 300 + number)).collect();
    assert_eq!(contents(&movie, 0), pictures);
    assert_eq!(language(&movie, 1), "jpn");
    assert!(left_out(&movie).is_empty());
}

#[test]
fn packets_can_have_something_in_front_or_behind() {
    let (writer, plain) = (usual(5000), read_all(usual(5000).file()).unwrap());
    for (front, behind) in [(4, 0), (0, 16)] {
        let d: Vec<u8> = writer.packets.iter().flat_map(|packet| [&vec![0x47; front][..], packet, &vec![0x47; behind]].concat()).collect();
        let movie = read_all([&d[..], &[0x47; 100]].concat()).unwrap();
        assert_eq!(movie.foreign.as_ref().unwrap().unrecognized, 100);
        for track in 0..2 {
            assert_eq!(contents(&movie, track), contents(&plain, track));
            assert_eq!(times(&movie, track), times(&plain, track));
        }
    }
}

#[test]
fn times_go_on_when_their_33_bits_begin_again() {
    for first in [TURN - 1, TURN - 901, TURN - 9000] {
        let mut writer = Writer::default();
        writer.tables(&[(2, PICTURES, &[]), (3, SOUND, &[])]);
        for number in 0..4 {
            let time = |ahead: i64| Some((first + ahead + number * 3600) % TURN);
            writer.pes(PICTURES, time(900), &mpeg2(1, 0, true, 50));
            writer.pes(SOUND, time(0), &mp3(0));
        }
        let movie = read_all(writer.file()).unwrap();
        // Sound begins with a whole sample, which can be a tick away.
        let times = times(&movie, 0);
        assert!((899..=901).contains(&times[0]), "{first} {times:?}");
        assert_eq!(times.windows(2).map(|pair| pair[1] - pair[0]).collect::<Vec<_>>(), [3600; 3]);
    }
}

#[test]
fn a_packet_that_is_sent_twice_counts_once() {
    let plain = read_all(usual(0).file()).unwrap();
    let count = usual(0).packets.len();
    for number in 0..count {
        let mut writer = usual(0);
        writer.packets.insert(number, writer.packets[number]);
        let movie = read_all(writer.file()).unwrap();
        for track in 0..2 {
            assert_eq!(contents(&movie, track), contents(&plain, track), "{number}");
        }
    }
}

#[test]
fn what_is_missing_damaged_or_hidden_is_an_error() {
    let writer = usual(0);
    let with = |change: &dyn Fn(&mut Vec<[u8; PACKET]>)| {
        let mut packets = writer.packets.clone();
        change(&mut packets);
        code(packets.concat())
    };
    // Every packet behind the first one of each stream is needed, except for its last.
    for number in (7..writer.packets.len() - 1).filter(|&number| number != 20) {
        assert_eq!(with(&|packets| _ = packets.remove(number)), "truncated", "{number}");
    }
    assert_eq!(with(&|packets| packets[8][0] = 0x46), "invalid_header");
    assert_eq!(with(&|packets| packets[4][1] |= 0x80), "invalid_header");
    assert_eq!(with(&|packets| packets[4][3] |= 0x80), "unsupported_combination");
    assert_eq!(with(&|packets| packets[1][180] ^= 1), "invalid_header");
    // Two recordings in one file.
    let two = [usual(900_000).file(), usual(0).file()].concat();
    assert_eq!(code(two), "unsupported_format");
    let mut later = usual(0);
    later.clock(PICTURES, 500_000, 0x80);
    assert_eq!(code(later.file()), "unsupported_format");
    assert_eq!(code(Writer::default().file()), "unsupported_format");
    let mut empty = Writer::default();
    (0..5).for_each(|_| empty.pes(SOUND, Some(0), &mp3(0)));
    assert_eq!(code(empty.file()), "missing_required_box");
}

#[test]
fn the_end_of_a_recording_loses_only_what_is_incomplete() {
    let mut writer = Writer::default();
    writer.tables(&[(2, PICTURES, &[]), (3, SOUND, &[])]);
    for number in 0..3 {
        // Without a length, as most writers leave it out for pictures.
        writer.put(PICTURES, &pes(Some(number * 3600), &mpeg2(1, 0, true, 600), false));
        writer.pes(SOUND, Some(number * 3600), &[mp3(1), mp3(2)].concat());
    }
    let whole = read_all(writer.file()).unwrap();
    assert_eq!((whole.tracks[0].samples.count(), whole.tracks[1].samples.count()), (3, 6));
    assert!(left_out(&whole).is_empty());
    // Without its last packet, the sound ends within a frame.
    writer.packets.pop();
    let movie = read_all(writer.file()).unwrap();
    assert_eq!((movie.tracks[0].samples.count(), movie.tracks[1].samples.count()), (3, 5));
    assert_eq!(left_out(&movie), ["PID 257 (mp3): 26 bytes behind the last whole frame"]);
    // And then the picture.
    writer.packets.truncate(writer.packets.len() - 2);
    let movie = read_all(writer.file()).unwrap();
    assert_eq!((movie.tracks[0].samples.count(), movie.tracks[1].samples.count()), (2, 4));
    assert_eq!(left_out(&movie), ["PID 256 (mpeg2video): the last picture, as the file ends within it"]);
}

#[test]
fn a_recording_begins_with_the_first_picture_that_can_be_decoded() {
    for (is_closed, kept) in [(false, vec![3, 4]), (true, vec![3, 1, 2, 4])] {
        let mut writer = Writer::default();
        writer.tables(&[(2, PICTURES, &[])]);
        for (kind, order) in [(2, 0), (1, 3), (3, 1), (3, 2), (2, 4)] {
            writer.pes(PICTURES, Some(order as i64 * 3600), &mpeg2(kind, order, is_closed, 10));
        }
        let movie = read_all(writer.file()).unwrap();
        let count = 5 - kept.len();
        let orders: Vec<u8> = contents(&movie, 0).iter().map(|picture| picture.last().unwrap() & 15).collect();
        assert_eq!(orders, kept);
        let first = kept.iter().min().copied().unwrap() as i64;
        assert_eq!(times(&movie, 0), kept.iter().map(|&order| (order as i64 - first) * 3600).collect::<Vec<_>>());
        let stated = format!("PID 256 (mpeg2video): {count} pictures at the beginning, which refer to pictures that are not in the file");
        assert_eq!(left_out(&movie), [stated]);
    }
}

fn ue(bits: &mut BitWriter, value: u32) {
    let length = (value + 1).ilog2();
    bits.put(0, length);
    bits.put(value + 1, length + 1);
}

/// A slice of H.264 that begins a picture: the type of its NAL unit, whether others refer
/// to it, `frame_num`, and the order in which it is shown.
fn slice(kind: u8, is_reference: bool, number: u32, order: u32) -> Vec<u8> {
    let mut bits = BitWriter::default();
    (ue(&mut bits, 0), ue(&mut bits, 7), ue(&mut bits, 0));
    bits.put(number, 4);
    if kind == 5 {
        ue(&mut bits, 0);
    }
    bits.put(2 * order, 6);
    bits.put(0xFFFF, 16);
    [&[(is_reference as u8) << 5 | kind][..], &bits.finish()].concat()
}


fn sps() -> Vec<u8> {
    let mut bits = BitWriter::default();
    // Baseline, level 1, set 0, 4 bits for the number, and order type 0 with 6 bits.
    bits.put(0x42_C0_0A, 24);
    [0, 0, 0, 2, 2].into_iter().for_each(|value| ue(&mut bits, value));
    bits.flag(false);
    [3, 2].into_iter().for_each(|value| ue(&mut bits, value));
    bits.put(0b1_1_0_0_1, 5);
    [&[0x67][..], &bits.finish()].concat()
}

fn stream(units: &[&[u8]]) -> Vec<u8> {
    units.iter().flat_map(|unit| [&[0, 0, 0, 1][..], unit].concat()).collect()
}

fn lengths(units: &[&[u8]]) -> Vec<u8> {
    units.iter().flat_map(|unit| [&(unit.len() as u32).to_be_bytes()[..], unit].concat()).collect()
}

#[test]
fn units_of_h264_get_their_lengths_and_lose_what_the_entry_states() {
    let (sps, pps, delimiter) = (sps(), [0x68, 0xCE, 0x38, 0x80], [9, 0xF0]);
    let pictures = [slice(5, true, 0, 0), slice(1, true, 1, 2), slice(1, false, 2, 1)];
    let mut writer = Writer::default();
    writer.tables(&[(0x1B, PICTURES, &[])]);
    for (number, (picture, time)) in pictures.iter().zip([0, 7200, 3600]).enumerate() {
        let sets: &[&[u8]] = if number == 0 { &[&sps, &pps] } else { &[&pps] };
        let units = [&[&delimiter[..]], sets, &[&[6, 5, 1, 9, 0x80], &picture[..]]].concat();
        writer.pes(PICTURES, Some(time), &stream(&units));
    }
    let movie = read_all(writer.file()).unwrap();
    assert_eq!(movie.tracks[0].codec, "h264");
    assert_eq!(times(&movie, 0), [0, 7200, 3600]);
    let expected: Vec<_> = pictures.iter().map(|picture| lengths(&[&[6, 5, 1, 9, 0x80], picture])).collect();
    assert_eq!(contents(&movie, 0), expected);
    let config = [&[1, 0x42, 0xC0, 0x0A, 0xFF, 0xE1, 0, sps.len() as u8][..], &sps, &[1, 0, 4], &pps].concat();
    assert!(movie.moov.windows(config.len()).any(|d| d == config));
}

#[test]
fn two_fields_of_h264_are_one_picture() {
    let mut bits = BitWriter::default();
    // Main, level 1, as above, but with fields.
    bits.put(0x4D_40_0A, 24);
    [0, 0, 0, 2, 2].into_iter().for_each(|value| ue(&mut bits, value));
    bits.flag(false);
    [3, 2].into_iter().for_each(|value| ue(&mut bits, value));
    bits.put(0b0_0_1_0_0_1, 6);
    let (sps, pps) = ([&[0x67][..], &bits.finish()].concat(), [0x68, 0xCE, 0x38, 0x80]);
    let field = |kind: u8, is_reference: bool, number: u32, is_bottom: bool, order: u32| {
        let mut bits = BitWriter::default();
        (ue(&mut bits, 0), ue(&mut bits, 7), ue(&mut bits, 0));
        bits.put(number, 4);
        bits.put(2 | is_bottom as u32, 2);
        if kind == 5 {
            ue(&mut bits, 0);
        }
        bits.put(order, 6);
        bits.put(0xFFFF, 16);
        [&[(is_reference as u8) << 5 | kind][..], &bits.finish()].concat()
    };
    // The second field of the first picture is no IDR picture any more. Behind the third
    // picture, some have one field only, which the next one does not complete: it has the
    // same place in the frame, others refer to it, or it has another number.
    let pictures = [
        (0, vec![field(5, true, 0, false, 0), field(1, true, 0, true, 1)]),
        (7200, vec![field(1, true, 1, false, 4), field(1, true, 1, true, 5)]),
        (3600, vec![field(1, false, 2, true, 3), field(1, false, 2, false, 2)]),
        (10800, vec![field(1, false, 2, false, 6)]),
        (14400, vec![field(1, false, 2, false, 8)]),
        (18000, vec![field(1, true, 2, true, 11), field(1, true, 2, false, 10)]),
        (21600, vec![field(1, true, 3, false, 12)]),
        (25200, vec![field(1, true, 4, true, 15), field(1, true, 4, false, 14)]),
    ];
    for is_second_timed in [true, false] {
        let mut writer = Writer::default();
        writer.tables(&[(0x1B, PICTURES, &[])]);
        for (number, (time, fields)) in pictures.iter().enumerate() {
            for (second, field) in fields.iter().enumerate() {
                let sets: &[&[u8]] = if number + second == 0 { &[&sps, &pps] } else { &[] };
                let time = (second == 0 || is_second_timed).then_some(time + 1800 * second as i64);
                writer.pes(PICTURES, time, &stream(&[sets, &[&field[..]]].concat()));
            }
        }
        let movie = read_all(writer.file()).unwrap();
        assert_eq!(times(&movie, 0), pictures.iter().map(|picture| picture.0).collect::<Vec<_>>());
        let expected: Vec<_> = pictures.iter().map(|(_, fields)| fields.iter().flat_map(|field| lengths(&[field])).collect::<Vec<_>>()).collect();
        assert_eq!(contents(&movie, 0), expected);
    }
}

#[test]
fn two_fields_of_mpeg2_are_one_picture() {
    let field = |kind: u8, order: u8, structure: u8| {
        let mut d = mpeg2(kind, order, true, 10);
        let at = d.windows(3).position(|bytes| bytes == [0x8F, 0xFF, 0xF3]).unwrap();
        d[at + 2] = 0xF0 | structure;
        d
    };
    let mut writer = Writer::default();
    writer.tables(&[(2, PICTURES, &[])]);
    // The second field of a picture that is coded for itself can refer to the first one.
    let pictures = [(1, 2, 0, 1), (2, 2, 3, 1), (3, 3, 1, 2), (3, 3, 2, 1)];
    let mut expected = Vec::new();
    for (first, second, order, structure) in pictures {
        let fields = [field(first, order, structure), field(second, order, 3 - structure)];
        writer.pes(PICTURES, Some(order as i64 * 3600), &fields[0]);
        writer.pes(PICTURES, Some(order as i64 * 3600 + 1800), &fields[1]);
        expected.push(fields.concat());
    }
    // A field without another one, a picture with both, and a whole frame behind it that has
    // the same number, because a new group begins.
    for (time, content) in [(14400, vec![field(2, 4, 1)]), (18000, vec![field(2, 0, 2), field(2, 0, 1)]), (21600, vec![mpeg2(1, 0, true, 10)])] {
        content.iter().for_each(|field| writer.pes(PICTURES, Some(time), field));
        expected.push(content.concat());
    }
    let movie = read_all(writer.file()).unwrap();
    assert_eq!(contents(&movie, 0), expected);
    assert_eq!(times(&movie, 0), [0, 10800, 3600, 7200, 14400, 18000, 21600]);
    assert!(left_out(&movie).is_empty());
}

/// The parameter sets and the one picture that x265 wrote for a grey picture of 64x48.
const HEVC: [&str; 3] = [
    "40010c01ffff0408000003009fa800000300001eba0240",
    "4201010408000003009fa800000300001ea02083165bab932bc05a020000030002000003003210",
    "4401c173c089",
];

fn hevc_sets() -> Vec<Vec<u8>> {
    HEVC.map(|set| (0..set.len() / 2).map(|at| u8::from_str_radix(&set[2 * at..2 * at + 2], 16).unwrap()).collect()).into()
}

#[test]
fn pictures_of_hevc_in_front_of_the_first_one_stay_if_they_can_be_decoded() {
    let sets = hevc_sets();
    let unit = |kind: u8, content: u8| vec![kind << 1, 1, 0x80 | content, 0x55];
    // IDR pictures with and without pictures that are shown before them, and a CRA picture.
    for (kind, early, kept) in [(19, 7, vec![3, 1, 2, 4]), (20, 1, vec![3, 1, 2, 4]), (21, 9, vec![3, 4])] {
        let mut writer = Writer::default();
        writer.tables(&[(0x24, PICTURES, &[])]);
        for (number, (kind, order)) in [(kind, 3), (early, 1), (early, 2), (1, 4)].into_iter().enumerate() {
            let mut units: Vec<&[u8]> = if number == 0 { sets.iter().map(|set| &set[..]).collect() } else { Vec::new() };
            let picture = unit(kind, order);
            units.push(&picture);
            writer.pes(PICTURES, Some(order as i64 * 3600), &stream(&units));
        }
        let movie = read_all(writer.file()).unwrap();
        let orders: Vec<u8> = contents(&movie, 0).iter().map(|picture| picture[6] & 15).collect();
        assert_eq!(orders, kept, "{kind}");
        assert_eq!(left_out(&movie).len(), (kept.len() < 4) as usize);
    }
}

#[test]
fn a_packet_is_filled_if_its_adaptation_field_states_nothing_more() {
    // Nothing, the byte that says so, the flags alone, flags and a clock, and bytes behind them.
    for (field, is_filled) in [
        (&[][..], false), (&[0], true), (&[1, 0], false), (&[7, 0x10, 0, 0, 0, 0, 0, 0], false), (&[2, 0, 0xFF], true),
        (&[8, 0x10, 0, 0, 0, 0, 0, 0, 0xFF], true), (&[3, 2, 1, 9], false), (&[4, 2, 1, 9, 0xFF], true),
    ] {
        let mut d = [&[0x47, 1, 0, 0x10 | (!field.is_empty() as u8) << 5][..], field].concat();
        d.resize(PACKET, 0x55);
        assert_eq!(Packet::read(&d).unwrap().is_filled, is_filled, "{field:?}");
    }
}

#[test]
fn a_stream_of_h264_without_a_beginning_is_refused() {
    let (sps, pps) = (sps(), [0x68, 0xCE, 0x38, 0x80]);
    for (units, message) in [
        (vec![&sps[..], &pps], "begin with none of the 1 pictures"),
        (vec![], "1 pictures and no parameter sets"),
    ] {
        let mut writer = Writer::default();
        writer.tables(&[(0x1B, PICTURES, &[])]);
        let picture = slice(1, true, 1, 2);
        writer.pes(PICTURES, Some(0), &stream(&[&units[..], &[&picture]].concat()));
        (0..3).for_each(|number| writer.clock(0x1F0, number, 0));
        let error = read_all(writer.file()).err().unwrap();
        assert_eq!(error.code, "unsupported_format");
        assert!(error.message.contains(message), "{}", error.message);
    }
}

#[test]
fn headers_of_sound_state_the_length_of_their_frame() {
    let read = |codec: &str, d: &[u8]| {
        let found = read_frame(codec, &[d, &[0; 9]].concat()).unwrap()?;
        Some((found.length, found.samples, found.rate, found.channels))
    };
    // 48 kHz, stereo, 200 bytes with a header of 7.
    assert_eq!(read("aac", &[0xFF, 0xF1, 0x4C, 0x80, 0x19, 0x1F, 0xFC]), Some((200, 1024, 48_000, 2)));
    assert_eq!(read("aac", &[0xFF, 0xF1, 0x4C, 0x80, 0, 0xFF, 0xFC]), None);
    // 5.1 channels with 448 kbit/s, and the two lengths of 44.1 kHz.
    assert_eq!(read("ac3", &[0x0B, 0x77, 0, 0, 0x1E, 0x40, 0xE1]), Some((1792, 1536, 48_000, 6)));
    assert_eq!(read("ac3", &[0x0B, 0x77, 0, 0, 0x54, 0x40, 0x40]), Some((834, 1536, 44_100, 2)));
    assert_eq!(read("ac3", &[0x0B, 0x77, 0, 0, 0x55, 0x40, 0x40]), Some((836, 1536, 44_100, 2)));
    assert_eq!(read("ac3", &[0x0B, 0x77, 0, 0, 0x94, 0x40, 0x44]), Some((1152, 1536, 32_000, 3)));
    assert_eq!(read("ac3", &[0x0B, 0x77, 0, 0, 0xC0, 0x40, 0x40]), None);
    assert_eq!(read("ac3", &[0x0B, 0x77, 0, 0, 0x26, 0x40, 0x40]), None);
    // E-AC-3: 1792 bytes, six blocks, 5.1 channels. Then half the sample rate.
    assert_eq!(read("ac3", &[0x0B, 0x77, 0x03, 0x7F, 0x3F, 0x80]), Some((1792, 1536, 48_000, 6)));
    assert_eq!(read("eac3", &[0x0B, 0x77, 0x00, 0x7F, 0xC4, 0x80]), Some((256, 1536, 24_000, 2)));
    assert_eq!(read("eac3", &[0x0B, 0x77, 0xC0, 0x7F, 0x34, 0x80]), None);
}

#[test]
fn sound_begins_with_a_frame_that_another_one_follows() {
    let mut writer = Writer::default();
    writer.tables(&[(3, SOUND, &[])]);
    // The end of a frame, in which something looks like a header.
    let rest = [&[1, 2, 3][..], &mp3(9)[..40]].concat();
    writer.pes(SOUND, Some(100), &[&rest[..], &mp3(1)].concat());
    writer.pes(SOUND, Some(2260), &[mp3(2), mp3(3)].concat());
    let movie = read_all(writer.file()).unwrap();
    assert_eq!(contents(&movie, 0), [mp3(1), mp3(2), mp3(3)]);
    assert_eq!(left_out(&movie), ["PID 257 (mp3): 43 bytes in front of the first frame"]);
    // Behind it, something else is damage.
    writer.pes(SOUND, Some(6580), &[&[0][..], &mp3(4)].concat());
    writer.pes(SOUND, Some(8740), &mp3(5));
    assert_eq!(code(writer.file()), "invalid_bitstream");
}

#[test]
fn the_checksum_is_that_of_the_standard() {
    assert_eq!(checksum(b"123456789"), 0x0376_E6E7);
    assert_eq!(checksum(&section(2, 1, b"anything")), 0);
}

#[test]
fn tables_can_be_long_and_follow_each_other() {
    let long = section(0x42, 9, &[7; 500]);
    let two = [&long[..], &program(&[(3, SOUND, &[])]), &[0xFF; 9]].concat();
    let mut sections = Sections::default();
    let mut found = sections.take(true, &[&[0][..], &two[..100]].concat()).unwrap();
    assert!(found.is_empty());
    found.extend(sections.take(false, &two[100..300]).unwrap());
    // The next section begins in this packet, behind the end of the first.
    found.extend(sections.take(true, &[&[(long.len() - 300) as u8][..], &two[300..]].concat()).unwrap());
    assert_eq!(found, [long.clone(), program(&[(3, SOUND, &[])])]);
    // A table without its beginning is not used.
    assert!(Sections::default().take(false, &long).unwrap().is_empty());
}

#[test]
fn streams_are_named_by_their_type_and_what_describes_them() {
    let (hdmv, own) = ([5, 4, b'H', b'D', b'M', b'V'], [5, 4, b'A', b'C', b'-', b'3']);
    let name = |kind: u8, described: &[u8], about: Option<&[u8]>| codec(kind, &descriptors(described), about);
    for (kind, described, expected) in [
        (0x81, &[][..], "ac3"), (0x06, &own, "ac3"), (0x06, &[0x6A, 1, 0], "ac3"), (0x06, &[0x7A, 1, 0], "eac3"),
        (0x06, &[0x56, 0], "dvb_teletext"), (0x06, &[0x59, 0], "dvb_subtitle"), (0x06, &[], "unknown"),
        (0x86, &[], "scte_35"), (0x86, &hdmv, "dts"), (0x80, &hdmv, "pcm_bluray"), (0x80, &[], "unknown"),
        (0x90, &hdmv, "hdmv_pgs_subtitle"), (0x05, &[], "sections"),
        // Cut off.
        (0x06, &own[..5], "unknown"),
    ] {
        assert_eq!(name(kind, described, None), expected, "{kind:02X}");
    }
    assert_eq!(name(0x83, &[], Some(b"HDMV")), "truehd");
}

#[test]
fn what_cannot_be_read_is_a_track_without_a_description_or_named() {
    let mut writer = Writer::default();
    writer.tables(&[(3, SOUND, &[]), (6, 0x102, &[0x59, 8, b'd', b'e', b'u', 0x10, 0, 1, 0, 1]), (0x86, 0x103, &[])]);
    writer.pes(SOUND, Some(0), &[mp3(0), mp3(1)].concat());
    writer.pes(0x102, Some(1000), &[1; 30]);
    writer.pes(0x102, None, &[2; 30]);
    writer.pes(0x102, Some(3000), &[3; 30]);
    writer.put(0x103, &[&[0][..], &section(0xFC, 1, &[0; 9])].concat());
    writer.put(0x11, &[&[0][..], &section(0x42, 1, &[0; 9])].concat());
    writer.put(0x1F0, &[0; 20]);
    let movie = read_all(writer.file()).unwrap();
    let names: Vec<&str> = movie.tracks.iter().map(|track| track.codec.as_str()).collect();
    assert_eq!(names, ["mp3", "dvb_subtitle"]);
    assert_eq!(contents(&movie, 1), [[[1; 30], [2; 30]].concat(), vec![3; 30]]);
    assert_eq!((times(&movie, 1), language(&movie, 1)), (vec![1000, 3000], "deu".to_string()));
    assert_eq!(left_out(&movie), [
        "PID 17: names of the services (SDT)", "PID 259: scte_35", "PID 496: no table describes it",
    ]);
}

#[test]
fn a_program_can_add_a_stream_but_not_change_one() {
    let with = |kind: u8| {
        let mut writer = Writer::default();
        writer.tables(&[(3, SOUND, &[])]);
        writer.pes(SOUND, Some(0), &[mp3(0), mp3(1)].concat());
        writer.tables(&[(kind, SOUND, &[]), (3, 0x102, &[])]);
        writer.pes(0x102, Some(4320), &[mp3(2), mp3(3)].concat());
        read_all(writer.file())
    };
    let movie = with(3).unwrap();
    assert_eq!((times(&movie, 0), times(&movie, 1)), (vec![0, 2160], vec![4320, 6480]));
    assert_eq!(with(0x0F).err().unwrap().code, "unsupported_format");
}

#[test]
fn an_elementary_stream_can_be_read_at_any_place() {
    let content: Vec<u8> = (0..400_000u32).map(|number| (number * 7 >> 3) as u8 | 1).collect();
    let mut writer = Writer::default();
    writer.tables(&[(6, SOUND, &[])]);
    for (number, part) in content.chunks(5000).enumerate() {
        writer.pes(SOUND, Some(number as i64 * 1000), part);
        writer.put(0x1F0, &[number as u8; 3000]);
    }
    let (movie, mut random) = (read_all(writer.file()).unwrap(), Random(7));
    for _ in 0..300 {
        let at = random.below(content.len() as u64) as usize;
        let mut d = vec![0; random.below((content.len() - at) as u64 + 1) as usize];
        movie.read(movie.tracks[0].samples.iter().next().unwrap().offset + at as u64, &mut d).unwrap();
        assert!(d == content[at..at + d.len()], "{at} {}", d.len());
    }
}

#[test]
fn damage_never_gets_further_than_an_error() {
    let (mut random, mut read, mut refused) = (Random(3), 0, 0);
    for _ in 0..3000 {
        let mut d = usual(0).file();
        for _ in 0..1 + random.below(4) {
            let packet = random.below((d.len() / PACKET) as u64) as usize * PACKET;
            let at = packet + random.one_of(&[1, 2, 3, 4, 5, 9, 13, 20, 40, 100]);
            d[at] = random.below(256) as u8;
        }
        match read_all(d) {
            Ok(movie) => {
                read += 1;
                (0..movie.tracks.len()).for_each(|track| drop(contents(&movie, track)));
            }
            Err(e) => {
                refused += 1;
                assert!(!e.message.is_empty());
            }
        }
    }
    assert!(read > 300 && refused > 300, "{read} {refused}");
}

#[test]
fn a_picture_without_a_time_is_an_error_and_no_early_one() {
    let sets = hevc_sets();
    let mut writer = Writer::default();
    writer.tables(&[(0x24, PICTURES, &[])]);
    for (number, (kind, time)) in [(21u8, Some(0)), (1, Some(3600)), (1, None), (1, Some(10800))].into_iter().enumerate() {
        let picture = [kind << 1, 1, 0x80 | number as u8, 0x55];
        let mut units: Vec<&[u8]> = if number == 0 { sets.iter().map(|set| &set[..]).collect() } else { Vec::new() };
        units.push(&picture);
        writer.pes(PICTURES, time, &stream(&units));
    }
    let e = read_all(writer.file()).err().unwrap();
    assert!(e.message.contains("states no time"), "{}", e.message);
}

#[test]
fn units_of_another_layer_do_not_begin_a_picture() {
    let sets = hevc_sets();
    let mut writer = Writer::default();
    writer.tables(&[(0x24, PICTURES, &[])]);
    for number in 0..3u8 {
        let base = [if number == 0 { 19 << 1 } else { 1 << 1 }, 1, 0x80 | number, 0x55];
        // A parameter set and a slice of layer 1 behind the picture, and a delimiter in front.
        let (delimiter, other_set, other) = ([35 << 1, 1, 0x50], [34 << 1, 9, 0xC1], [1 << 1, 9, 0x80, 0x55]);
        let mut units: Vec<&[u8]> = vec![&delimiter];
        if number == 0 {
            units.extend(sets.iter().map(|set| &set[..]));
        }
        units.extend([&base[..], &other_set, &other]);
        writer.pes(PICTURES, Some(number as i64 * 3600), &stream(&units));
    }
    let movie = read_all(writer.file()).unwrap();
    assert_eq!(times(&movie, 0), [0, 3600, 7200]);
    assert!(contents(&movie, 0).iter().all(|picture| picture.len() == 8));
    assert_eq!(left_out(&movie), ["PID 256 (hevc): the second view or further layers of the pictures"]);
}

/// A High 4:2:2 parameter set of H.264 for 1920x1088 stored samples: whether there can be
/// fields, how many units are cut off on the right and at the bottom, and the clock.
fn large_sps(has_fields: bool, format: u32, cropped: [u32; 2], tick: Option<(u32, u32)>) -> Vec<u8> {
    let mut bits = BitWriter::default();
    bits.put(0x7A_00_28, 24);
    ue(&mut bits, 0);
    ue(&mut bits, format);
    [0, 0].into_iter().for_each(|value| ue(&mut bits, value));
    bits.put(0, 2);
    [0, 0, 2, 2].into_iter().for_each(|value| ue(&mut bits, value));
    bits.flag(false);
    [119, if has_fields { 33 } else { 67 }].into_iter().for_each(|value| ue(&mut bits, value));
    bits.flag(!has_fields);
    if has_fields {
        bits.flag(false);
    }
    bits.put(0b1_1, 2);
    [0, cropped[0], 0, cropped[1]].into_iter().for_each(|value| ue(&mut bits, value));
    bits.flag(tick.is_some());
    if let Some((units, scale)) = tick {
        bits.put(0b0000_1, 5);
        for number in [units, scale] {
            (bits.put(number >> 16, 16), bits.put(number & 0xFFFF, 16));
        }
        bits.put(0b1_0_0_0_0, 5);
    }
    bits.put(1, 1);
    [&[0x67][..], &bits.finish()].concat()
}

#[test]
fn cropped_pictures_have_the_size_that_the_standard_states() {
    let size = |right: u32, format: u32| {
        let sps = crate::h264::parse_sps(&crate::h264::rbsp(&large_sps(false, format, [right, 0], None)[1..])).unwrap();
        sps.display_size()
    };
    assert_eq!([0, 1, 2].map(|format| size(3, format)), [(1917, 1088), (1914, 1088), (1914, 1088)]);
    for (has_fields, format, cropped) in [(true, 2, 4), (false, 2, 8), (true, 1, 2), (false, 1, 4), (true, 0, 4)] {
        let sps = crate::h264::parse_sps(&crate::h264::rbsp(&large_sps(has_fields, format, [0, cropped], None)[1..])).unwrap();
        assert_eq!(sps.display_size(), (1920, 1080), "{has_fields} {format}");
    }
}

#[test]
fn a_single_picture_lasts_as_long_as_the_stream_says() {
    let file = |kind: u8, units: &[&[u8]], content: &[u8]| {
        let mut writer = Writer::default();
        writer.tables(&[(kind, PICTURES, &[])]);
        writer.pes(PICTURES, Some(900), &if units.is_empty() { content.to_vec() } else { stream(units) });
        read_all(writer.long_file())
    };
    let pps = [0x68, 0xCE, 0x38, 0x80];
    let mut idr = BitWriter::default();
    (ue(&mut idr, 0), ue(&mut idr, 7), ue(&mut idr, 0));
    idr.put(0, 4);
    ue(&mut idr, 0);
    idr.put(0xFFFF, 16);
    let idr = [&[0x65][..], &idr.finish()].concat();
    let length = |movie: R<Movie>| {
        let movie = movie.unwrap();
        let sample = movie.tracks[0].samples.iter().next().unwrap();
        sample.duration as i64 * 90_000 / movie.tracks[0].timescale as i64
    };
    assert_eq!(length(file(0x1B, &[&large_sps(false, 1, [0, 4], Some((1001, 60_000))), &pps, &idr], &[])), 3003);
    assert_eq!(length(file(2, &[], &mpeg2(1, 0, true, 10))), 3600);
    let sets = hevc_sets();
    let picture = [19 << 1, 1, 0x80, 0x55];
    let units: Vec<&[u8]> = sets.iter().map(|set| &set[..]).chain([&picture[..]]).collect();
    assert_eq!(length(file(0x24, &units, &[])), 3600);
    let e = file(0x1B, &[&large_sps(false, 1, [0, 4], None), &pps, &idr], &[]).err().unwrap();
    assert_eq!(e.code, "unsupported_format");
    assert!(e.message.contains("for how long"), "{}", e.message);
}

#[test]
fn a_counter_that_stays_the_same_is_no_repetition_if_the_content_differs() {
    let mut writer = Writer::default();
    writer.tables(&[(6, SOUND, &[])]);
    writer.pes(SOUND, Some(0), &[1; 170]);
    writer.pes(SOUND, Some(1000), &[2; 160]);
    // The second packet has the counter of the first one, and says that it begins anew.
    let last = writer.packets.last_mut().unwrap();
    last[3] &= 0xF0;
    assert!(last[4] > 0);
    last[5] |= 0x80;
    writer.counters.insert(SOUND, 0);
    writer.pes(SOUND, Some(2000), &[3; 165]);
    let movie = read_all(writer.file()).unwrap();
    assert_eq!(contents(&movie, 0), [vec![1; 170], vec![2; 160], vec![3; 165]]);
}

#[test]
fn headers_of_mpeg2_keep_the_zeros_at_their_end() {
    let mut first = mpeg2(1, 0, true, 10);
    // The size of the buffer, which is the end of the header, is a multiple of 32.
    first[11] = 0;
    // And with both matrices, and a display extension that describes no colours.
    let matrices = [&[0, 0, 1, 0xB3, 4, 0, 0x30, 0x13, 0xFF, 0xFF, 0xE0, 0x1A][..], &[16; 63], &[17], &[16; 64]].concat();
    let extensions = [0, 0, 1, 0xB5, 0x14, 0x8A, 0, 1, 0, 0, 0, 0, 1, 0xB5, 0x20, 1, 0, 0, 0x80];
    for (headers, rest) in [(&first[..22], &first[22..]), (&[&matrices[..], &extensions].concat()[..], &first[22..])] {
        let mut writer = Writer::default();
        writer.tables(&[(2, PICTURES, &[])]);
        writer.pes(PICTURES, Some(0), &[headers, rest].concat());
        writer.pes(PICTURES, Some(3600), &mpeg2(2, 1, true, 10));
        let movie = read_all(writer.long_file()).unwrap();
        // In `esds` they are followed by the next descriptor (ISO/IEC 14496-1, 7.2.6.8).
        let found = movie.moov.windows(headers.len() + 1).any(|d| d.starts_with(headers) && d[headers.len()] == 6);
        assert!(found, "{} bytes", headers.len());
    }
}

#[test]
fn an_incomplete_picture_is_named_even_if_it_is_the_only_one() {
    let mut writer = Writer::default();
    writer.tables(&[(2, PICTURES, &[]), (3, SOUND, &[])]);
    writer.pes(SOUND, Some(0), &[mp3(0), mp3(1)].concat());
    writer.pes(PICTURES, Some(0), &mpeg2(1, 0, true, 400));
    writer.packets.pop();
    let movie = read_all(writer.file()).unwrap();
    assert_eq!(movie.tracks.len(), 1);
    assert_eq!(left_out(&movie), ["PID 256 (mpeg2video): its only picture, as the file ends within it"]);
}

#[test]
fn what_stands_in_front_of_the_table_of_a_later_stream_is_named() {
    let mut writer = Writer::default();
    writer.tables(&[(3, SOUND, &[])]);
    writer.pes(SOUND, Some(0), &[mp3(0), mp3(1)].concat());
    writer.pes(0x102, Some(0), &[mp3(2), mp3(3)].concat());
    writer.tables(&[(3, SOUND, &[]), (3, 0x102, &[])]);
    writer.pes(0x102, Some(4320), &[mp3(4), mp3(5)].concat());
    let movie = read_all(writer.file()).unwrap();
    assert_eq!(contents(&movie, 1), [mp3(4), mp3(5)]);
    assert_eq!(left_out(&movie), ["PID 258 (mp3): what stands in front of the table that describes it"]);
}

/// A frame of AAC-LC with 48 kHz and two channels.
fn adts(content: u8, length: usize, blocks: u8) -> Vec<u8> {
    let head = [0xFF, 0xF1, 0x4C, 0x80 | (length >> 11) as u8, (length >> 3) as u8, (length << 5) as u8 | 0x1F, 0xFC | blocks];
    [&head[..], &vec![content; length - 7]].concat()
}

#[test]
fn what_looks_like_an_unsupported_frame_in_front_of_the_first_one_is_passed_over() {
    let file = |content: &[u8]| {
        let mut writer = Writer::default();
        writer.tables(&[(0x0F, SOUND, &[])]);
        writer.pes(SOUND, Some(0), content);
        read_all(writer.long_file())
    };
    let frames = [adts(1, 50, 0), adts(2, 60, 0), adts(3, 70, 0)];
    // The first looks like a frame with several blocks, the second has no length.
    for front in [&[0xFF, 0xF1, 0x4C, 0x80, 4, 0x1F, 0xFD, 5][..], &[0xFF, 0xF1, 0x4C, 0x80, 0, 0x1F, 0xFD, 5]] {
        let movie = file(&[front, &frames.concat()].concat()).unwrap();
        assert_eq!(contents(&movie, 0), frames.clone().map(|frame| frame[7..].to_vec()));
        assert_eq!(left_out(&movie), ["PID 257 (aac): 8 bytes in front of the first frame"]);
    }
    // Real ones are still named.
    let e = file(&[adts(1, 50, 1), adts(2, 50, 1), adts(3, 50, 1)].concat()).err().unwrap();
    assert!(e.message.contains("several blocks"), "{}", e.message);
}

#[test]
fn sound_from_the_start_says_that_nothing_is_in_front_of_it() {
    let mut writer = Writer::default();
    writer.tables(&[(0x0F, SOUND, &[])]);
    for i in 0..5 {
        writer.pes(SOUND, Some(90_000 + 1920 * i), &adts(i as u8, 200, 0));
    }
    let movie = read_all(writer.long_file()).unwrap();
    let track = &movie.tracks[0];
    let edits: Vec<_> = track.edits.iter().flatten().map(|edit| edit.media_time).collect();
    assert_eq!((edits, track.has_roll, track.samples.count()), (vec![0], true, 5));
}

#[test]
fn a_long_table_can_have_a_packet_twice_or_lose_one() {
    // 60 streams, so that the table takes four packets.
    let mut streams: Vec<(u8, usize, &[u8])> = (0..60).map(|number| (3, SOUND + number, &[0x0A, 4, b'd', b'e', b'u', 0][..])).collect();
    // With this, the second packet begins with a stream, which looks like a table that is
    // shorter than what follows.
    streams[0].2 = &[0x0A, 4, b'd', b'e', b'u', 0, 0xFF, 4, 0, 0, 0, 0];
    let mut writer = Writer::default();
    writer.tables(&streams);
    writer.tables(&streams);
    writer.pes(SOUND, Some(0), &[mp3(0), mp3(1)].concat());
    let of = |change: &dyn Fn(&mut Vec<[u8; PACKET]>)| {
        let mut packets = writer.packets.clone();
        change(&mut packets);
        read_all(packets.concat()).map(|movie| contents(&movie, 0))
    };
    let expected = vec![mp3(0), mp3(1)];
    assert_eq!(writer.packets.len(), 12);
    assert_eq!(of(&|_| ()).unwrap(), expected);
    assert_eq!(of(&|packets| packets.insert(2, packets[2])).unwrap(), expected);
    // The tables come twice, so that each packet of them can be lost. Without the first one
    // of a table, those behind it belong to none.
    for lost in 0..10 {
        assert_eq!(of(&|packets| _ = packets.remove(lost)).unwrap(), expected, "{lost}");
    }
}

/// Notes how much is read.
struct Counted(Vec<u8>, std::sync::atomic::AtomicU64);

impl Source for Counted {
    fn length(&self) -> u64 {
        self.0.len() as u64
    }

    fn read_at(&self, at: u64, into: &mut [u8]) -> R<()> {
        self.1.fetch_add(into.len() as u64, std::sync::atomic::Ordering::Relaxed);
        into.copy_from_slice(&self.0[at as usize..][..into.len()]);
        Ok(())
    }
}

#[test]
fn a_pause_in_a_stream_is_not_read_with_it() {
    let mut writer = Writer::default();
    writer.tables(&[(6, SOUND, &[])]);
    writer.pes(SOUND, Some(0), &[1; 3000]);
    (0..20_000).for_each(|number| writer.put(0x1F0, &[number as u8; 184]));
    writer.pes(SOUND, Some(90_000), &[2; 3000]);
    let file = Arc::new(Counted(writer.file(), Default::default()));
    let movie = Movie::read_input(Input::made(file.clone())).unwrap();
    let before = file.1.load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!(contents(&movie, 0), [[1; 3000], [2; 3000]]);
    let read = file.1.load(std::sync::atomic::Ordering::Relaxed) - before;
    assert!(read < 20_000, "{read}");
}
