//! Files are put together byte by byte, so that each rule is tested with a file
//! that nothing but the rule decides.

use super::*;
use crate::movie::{Movie, Preroll};

/// An element. Its length has as many bytes as it needs, or eight.
fn element(id: u32, content: &[u8]) -> Vec<u8> {
    let id = id.to_be_bytes();
    let id = &id[id.iter().position(|&byte| byte != 0).unwrap()..];
    let length = content.len() as u64;
    let size = match length < 127 {
        true => vec![0x80 | length as u8],
        false => (1 << 56 | length).to_be_bytes().to_vec(),
    };
    [id, &size, content].concat()
}

/// An element without a stated length.
fn open(id: u32, content: &[u8]) -> Vec<u8> {
    [&id.to_be_bytes()[..], &[0x01], &[0xFF; 7], content].concat()
}

fn uint(id: u32, value: u64) -> Vec<u8> {
    element(id, &value.to_be_bytes())
}

fn real(id: u32, value: f64) -> Vec<u8> {
    element(id, &value.to_be_bytes())
}

fn head(document: &str) -> Vec<u8> {
    element(EBML, &element(0x4282, document.as_bytes()))
}

fn info(more: &[u8]) -> Vec<u8> {
    element(INFO, &[&uint(0x2A_D7B1, 1_000_000), more].concat())
}

fn entry(number: u64, kind: u64, codec: &str, more: &[u8]) -> Vec<u8> {
    element(0xAE, &[&uint(0xD7, number), &uint(0x83, kind), &element(0x86, codec.as_bytes()), more].concat())
}

/// 16-bit sound with 1000 samples a second, so that a sample lasts a tick.
fn sound(number: u64, more: &[u8]) -> Vec<u8> {
    let audio = element(0xE1, &[real(0xB5, 1000.0), uint(0x9F, 1), uint(0x6264, 16)].concat());
    entry(number, 2, "A_PCM/INT/LIT", &[&audio, more].concat())
}

/// Motion JPEG, whose frames can have any content.
fn picture(number: u64, video: &[u8], more: &[u8]) -> Vec<u8> {
    let video = element(0xE0, &[&uint(0xB0, 64), &uint(0xBA, 48), video].concat());
    entry(number, 1, "V_MJPEG", &[&video, more].concat())
}

/// The content of a block.
fn block(track: u8, time: i16, flags: u8, rest: &[u8]) -> Vec<u8> {
    [&[0x80 | track], &time.to_be_bytes()[..], &[flags], rest].concat()
}

fn simple(track: u8, time: i16, frame: &[u8]) -> Vec<u8> {
    element(0xA3, &block(track, time, 0x80, frame))
}

fn cluster(time: u64, blocks: &[Vec<u8>]) -> Vec<u8> {
    element(CLUSTER, &[uint(0xE7, time), blocks.concat()].concat())
}

/// A file with these tracks, and `rest` behind them.
fn file(more: &[u8], tracks: &[Vec<u8>], rest: &[Vec<u8>]) -> Vec<u8> {
    let content = [info(&[&real(0x4489, 1000.0), more].concat()), element(TRACKS, &tracks.concat()), rest.concat()].concat();
    [head("matroska"), element(SEGMENT, &content)].concat()
}

fn read_all(d: Vec<u8>) -> R<Movie> {
    Movie::read_input(d.into())
}

fn code(d: Vec<u8>) -> String {
    read_all(d).err().map(|e| e.code).unwrap_or_default()
}

/// The bytes that lie next to each other in the file, which are those of a block for
/// uncompressed sound, and of each sample for everything else.
fn contents(movie: &Movie, track: usize) -> Vec<Vec<u8>> {
    let read = |offset: u64, size: u64| {
        let mut bytes = vec![0; size as usize];
        movie.read(offset, &mut bytes).unwrap();
        bytes
    };
    let samples = &movie.tracks[track].samples;
    match movie.tracks[track].codec.starts_with("pcm") {
        true => samples.extents().map(|place| read(place.start, place.end - place.start)).collect(),
        false => samples.iter().map(|sample| read(sample.offset, sample.size as u64)).collect(),
    }
}

/// The edit list: when each part begins and ends in the movie, in milliseconds, and
/// where in the media it begins. -1 if nothing is played.
fn edits(movie: &Movie, track: usize) -> Vec<(u64, i64)> {
    let length = |units: u64| units * 1000 / movie.timescale as u64;
    movie.tracks[track].edits.iter().flatten().map(|edit| (length(edit.segment_duration), edit.media_time)).collect()
}

/// When the pictures are shown, in units of the media timescale, without the delay.
fn shown_at(movie: &Movie, track: usize) -> Vec<i64> {
    let times: Vec<i64> = movie.tracks[track].samples.iter().map(|sample| sample.composition()).collect();
    let first = times.iter().min().copied().unwrap_or(0);
    times.iter().map(|time| time - first).collect()
}

#[test]
fn frames_are_found_in_every_kind_of_lacing() {
    let frames: [&[u8]; 3] = [&[1; 300], &[2; 260], &[3; 40]];
    let data = frames.concat();
    // Sums of bytes up to 255; a length and differences; equal lengths; a single frame.
    let xiph = [&[2, 255, 45, 255, 5][..], &data].concat();
    // 300, then 260 - 300 = -40, each in two bytes with a bias of 8191.
    let differences = [&[2, 0x41, 0x2C, 0x40 | (8151u16 >> 8) as u8, 8151u16 as u8][..], &data].concat();
    let equal = [&[2][..], &data].concat();
    let blocks = |apart: i16| {
        cluster(0, &[
            element(0xA3, &block(1, 0, 0x82, &xiph)),
            element(0xA3, &block(1, apart, 0x86, &differences)),
            element(0xA3, &block(1, 2 * apart, 0x84, &equal)),
            simple(1, 3 * apart, &data),
        ])
    };
    let video = element(0xE0, &[uint(0xB0, 64), uint(0xBA, 48)].concat());
    let pictures = entry(1, 1, "V_MPEG2", &[video, uint(0x23E383, 10_000_000)].concat());
    let movie = read_all(file(&[], &[pictures], &[blocks(30)])).unwrap();
    let parts: Vec<Vec<u8>> = frames.iter().map(|frame| frame.to_vec()).collect();
    let thirds: Vec<Vec<u8>> = data.chunks(200).map(<[u8]>::to_vec).collect();
    assert_eq!(contents(&movie, 0), [&parts[..], &parts, &thirds, &[data.clone()]].concat());
    assert_eq!(shown_at(&movie, 0), (0..10).map(|number| number * 100).collect::<Vec<i64>>());

    // Uncompressed sound has a sample for each point in time, two bytes long here.
    let movie = read_all(file(&[], &[sound(1, &[])], &[blocks(300)])).unwrap();
    assert_eq!(contents(&movie, 0).concat(), data.repeat(4));
    assert!(movie.tracks[0].samples.iter().all(|sample| (sample.duration, sample.size) == (1, 2)));
    assert_eq!((movie.tracks[0].samples.count(), &movie.tracks[0].edits), (1200, &None));
}

#[test]
fn lacing_that_does_not_fit_is_refused() {
    for (flags, rest) in [
        (0x82, &[1, 255][..]),
        (0x82, &[1, 9, 0, 0]),
        (0x84, &[1, 0, 0, 0]),
        (0x86, &[1, 0x8A, 0, 0]),
        (0x86, &[2, 0x81, 0x80, 0, 0]),
        (0x86, &[1]),
        (0x80, &[0, 0, 0]),
    ] {
        let blocks = [element(0xA3, &block(1, 0, flags, rest))];
        assert_eq!(code(file(&[], &[sound(1, &[])], &[cluster(0, &blocks)])), "invalid_bitstream", "{flags:x} {rest:?}");
    }
}

#[test]
fn clusters_without_a_length_end_where_the_next_element_begins() {
    let clusters = [
        open(CLUSTER, &[uint(0xE7, 0), simple(1, 0, &[1; 200])].concat()),
        open(CLUSTER, &[uint(0xE7, 100), simple(1, 0, &[2; 200])].concat()),
        element(INDEXES[1], &[]),
    ];
    let content = [info(&[]), element(TRACKS, &sound(1, &[])), clusters.concat()].concat();
    let whole = [head("webm"), open(SEGMENT, &content)].concat();
    let movie = read_all(whole.clone()).unwrap();
    assert_eq!(contents(&movie, 0), [vec![1; 200], vec![2; 200]]);
    assert_eq!((movie.format_name(), movie.file_size()), ("matroska,webm", whole.len() as u64));
    assert_eq!(movie.foreign.as_ref().unwrap().unrecognized, 0);

    // The recording stops inside the last block, or inside its header.
    let end = whole.len() - 5;
    for cut in [1, 100, 205] {
        let movie = read_all(whole[..end - cut].to_vec()).unwrap();
        assert_eq!(contents(&movie, 0), [vec![1; 200]]);
        assert_eq!(movie.foreign.as_ref().unwrap().unrecognized, 213 - cut as u64);
    }
}

#[test]
fn a_finished_file_that_is_cut_short_is_refused() {
    let d = file(&[], &[sound(1, &[])], &[cluster(0, &[simple(1, 0, &[1; 200]), simple(1, 100, &[2; 200])])]);
    assert!(read_all(d.clone()).is_ok());
    for cut in [1, 150, 201, 300] {
        assert_eq!(code(d[..d.len() - cut].to_vec()), "truncated", "{cut}");
    }
}

#[test]
fn pictures_keep_their_order_and_the_exact_rate() {
    // I P B B in the order of decoding, 29.97 a second, in whole milliseconds.
    let blocks = [(0, 1), (100, 2), (33, 3), (67, 4)].map(|(time, content)| simple(1, time, &[content]));
    let track = picture(1, &[], &uint(0x23_E383, 33_366_667));
    let movie = read_all(file(&[], &[track.clone()], &[cluster(0, &blocks)])).unwrap();
    assert_eq!(movie.tracks[0].timescale, 30_000);
    assert_eq!(shown_at(&movie, 0), [0, 3003, 1001, 2002]);
    assert_eq!(edits(&movie, 0), [(133, 1001)]);
    assert!(movie.tracks[0].samples.iter().all(|sample| sample.duration == 1001));

    // A picture that is not on the grid: then the times are those of the file.
    let blocks = [0, 33, 80].map(|time| simple(1, time, &[1]));
    let movie = read_all(file(&[], &[track], &[cluster(0, &blocks)])).unwrap();
    assert_eq!((movie.tracks[0].timescale, shown_at(&movie, 0)), (1000, vec![0, 33, 80]));

    // One is left out, and the others stay where they are.
    let track = picture(1, &[], &uint(0x23_E383, 40_000_000));
    let blocks = [0, 40, 120].map(|time| simple(1, time, &[1]));
    let movie = read_all(file(&[], &[track], &[cluster(5000, &blocks)])).unwrap();
    assert_eq!((movie.tracks[0].timescale, shown_at(&movie, 0)), (10_000, vec![0, 400, 1200]));
    assert_eq!(edits(&movie, 0), [(5000, -1), (160, 0)]);
}

#[test]
fn only_marked_pictures_are_key_pictures() {
    let reference = element(0xFB, &[0xFF]);
    let blocks = [
        element(0xA0, &element(0xA1, &block(1, 0, 0, &[1]))),
        element(0xA0, &[element(0xA1, &block(1, 40, 0, &[2])), reference, uint(0x9B, 70)].concat()),
        element(0xA3, &block(1, 80, 0, &[3])),
        simple(1, 120, &[4]),
    ];
    let movie = read_all(file(&[], &[picture(1, &[], &[])], &[cluster(0, &blocks)])).unwrap();
    let syncs: Vec<bool> = movie.tracks[0].samples.iter().map(|sample| sample.sync).collect();
    assert_eq!(syncs, [true, false, false, true]);
}

#[test]
fn sound_that_is_not_played_stays_hidden() {
    // 20 samples in front, and 30 of the last 100 at the end.
    let more = [uint(0x56AA, 20_000_000), uint(0x56BB, 150_000_000)].concat();
    let last = element(0xA0, &[element(0xA1, &block(1, 100, 0, &[2; 200])), uint(0x75A2, 30_000_000)].concat());
    let movie = read_all(file(&[], &[sound(1, &more)], &[cluster(0, &[simple(1, 0, &[1; 200]), last])])).unwrap();
    assert_eq!(edits(&movie, 0), [(150, 20)]);
    assert!(movie.tracks[0].has_roll);
}

#[test]
fn frames_of_aac_need_the_one_in_front() {
    let audio = element(0xE1, &[real(0xB5, 44_100.0), uint(0x9F, 2)].concat());
    for (preroll, distance) in [(None, 1), (Some(80_000_000), 4)] {
        let more = [audio.clone(), element(0x63A2, &[0x12, 0x10]), preroll.map_or(Vec::new(), |time| uint(0x56BB, time))].concat();
        let blocks = [0, 23, 46].map(|time| simple(1, time, &[1; 200]));
        let movie = read_all(file(&[], &[entry(1, 2, "A_AAC", &more)], &[cluster(0, &blocks)])).unwrap();
        assert!(movie.tracks[0].has_roll);
        assert_eq!(movie.tracks[0].preroll(&movie.moov), Preroll::Samples(distance));
    }
}

#[test]
fn pauses_in_the_sound_are_kept_and_rounded_times_are_not_pauses() {
    let blocks = [0, 101, 199, 300, 500].map(|time| simple(1, time, &[1; 200]));
    let movie = read_all(file(&[], &[sound(1, &[])], &[cluster(0, &blocks)])).unwrap();
    assert_eq!(edits(&movie, 0), [(400, 0), (100, -1), (100, 400)]);
    // The second part begins before the first one has ended.
    let blocks = [0, 100, 120].map(|time| simple(1, time, &[1; 200]));
    let movie = read_all(file(&[], &[sound(1, &[])], &[cluster(0, &blocks)])).unwrap();
    assert_eq!(edits(&movie, 0), [(120, 0), (100, 200)]);
}

#[test]
fn bytes_that_all_frames_share_come_back() {
    let compression = [uint(0x4254, 3), element(0x4255, &[7, 8])].concat();
    let encodings = element(0x6D80, &element(0x6240, &element(0x5034, &compression)));
    let blocks = [simple(1, 0, &[1, 2]), simple(1, 2, &[3, 4])];
    let movie = read_all(file(&[], &[sound(1, &encodings)], &[cluster(0, &blocks)])).unwrap();
    assert_eq!(contents(&movie, 0).concat(), [7, 8, 1, 2, 7, 8, 3, 4]);

    // ProRes lacks the length of the frame and its mark.
    let video = element(0xE0, &[uint(0xB0, 64), uint(0xBA, 48)].concat());
    let track = entry(1, 1, "V_PRORES", &[video, element(0x63A2, b"apcn")].concat());
    let movie = read_all(file(&[], &[track], &[cluster(0, &[simple(1, 0, &[9, 9, 9])])])).unwrap();
    assert_eq!(contents(&movie, 0), [b"\0\0\0\x0Bicpf\x09\x09\x09"]);
    assert_eq!(movie.tracks[0].codec, "prores");
}

#[test]
fn the_shape_of_the_picture_is_stated() {
    let shown = [uint(0x54B0, 120), uint(0x54BA, 40), uint(0x54CC, 4)].concat();
    let movie = read_all(file(&[], &[picture(1, &shown, &[])], &[cluster(0, &[simple(1, 0, &[1])])])).unwrap();
    let (_, width, height) = movie.display(0).unwrap();
    assert_eq!((width, height), (120.0, 40.0));
    // The axes of the turned picture, and where its corner gets to.
    for (roll, matrix) in [
        (90.0, [0.0, -1.0, 1.0, 0.0, 0.0, 64.0]),
        (180.0, [-1.0, 0.0, 0.0, -1.0, 64.0, 48.0]),
        (-90.0, [0.0, 1.0, -1.0, 0.0, 48.0, 0.0]),
    ] {
        let turned = element(0x7670, &real(0x7675, roll));
        let movie = read_all(file(&[], &[picture(1, &turned, &[])], &[cluster(0, &[simple(1, 0, &[1])])])).unwrap();
        let (m, ..) = movie.display(0).unwrap();
        assert_eq!([m[0], m[1], m[3], m[4], m[6], m[7]], matrix, "{roll}");
    }
}

#[test]
fn texts_become_subtitles_with_pauses() {
    let track = entry(2, 17, "S_TEXT/UTF8", &element(0x22_B59C, b"jpn"));
    let text = |time: i16, length: u64, text: &str| {
        element(0xA0, &[element(0xA1, &block(2, time, 0, text.as_bytes())), uint(0x9B, length)].concat())
    };
    let blocks = [simple(1, 0, &[1]), text(500, 1000, "One\r\ntwo"), text(1500, 500, "<font color=red>three</font>")];
    let movie = read_all(file(&[], &[picture(1, &[], &[]), track], &[cluster(0, &blocks)])).unwrap();
    let start = |content: &Vec<u8>| content[2..2 + content[1] as usize].to_vec();
    assert_eq!(contents(&movie, 1).iter().map(start).collect::<Vec<_>>(), [&b""[..], b"One\ntwo", b"three"]);
    let durations: Vec<u32> = movie.tracks[1].samples.iter().map(|sample| sample.duration).collect();
    assert_eq!((durations, movie.tracks[1].timescale), (vec![500, 1000, 500], 1000));
    assert_eq!(movie.foreign.unwrap().left_out, ["Tracks/TrackEntry[1]: styles and positions of subtitles"]);
}

#[test]
fn what_the_movie_cannot_state_is_reported() {
    let atom = |start: u64, more: &[u8]| element(0xB6, &[&uint(0x91, start), more].concat());
    let title = |text: &str| element(0x80, &element(0x85, text.as_bytes()));
    let atoms = [atom(0, &title("A")), atom(SECOND as u64, &[title("B"), atom(5, &[])].concat()), atom(7, &uint(0x98, 1))];
    let rest = [
        element(CHAPTERS, &element(0x45B9, &atoms.concat())),
        element(ATTACHMENTS, &[]),
        element(TAGS, &[]),
        cluster(0, &[simple(1, 0, &[1; 200])]),
        element(TAGS, &[]),
    ];
    let movie = read_all(file(&element(0x7BA9, b"Title"), &[sound(1, &uint(0x55AA, 1))], &rest)).unwrap();
    assert_eq!(movie.foreign.unwrap().left_out, [
        "Attachments",
        "Chapters/EditionEntry/ChapterAtom",
        "Chapters/EditionEntry/ChapterAtom/ChapterAtom",
        "Tags (2 times)",
        "Tracks/TrackEntry[0]/FlagForced",
    ]);
    let has = |content: &[u8]| movie.moov.windows(content.len()).any(|bytes| bytes == content);
    assert!(has(b"Title") && has(b"\x01A") && has(b"\x01B"));
}

#[test]
fn tracks_of_unknown_codecs_are_described_but_not_copied() {
    let tracks = [sound(1, &[]), entry(2, 17, "S_TEXT/ASS", &[]), entry(3, 2, "A_EXAMPLE", &[])];
    let blocks = [simple(1, 0, &[1; 200]), simple(2, 0, b"text"), simple(3, 0, &[1, 2, 3])];
    let movie = read_all(file(&[], &tracks, &[cluster(0, &blocks)])).unwrap();
    let codecs: Vec<&str> = movie.tracks.iter().map(|track| &*track.codec).collect();
    assert_eq!(codecs, ["pcm_s16le", "ass", "a_example"]);
    assert!(crate::mux::check_input(&movie, None, |_, index| index == 0).is_ok());
    assert_eq!(crate::mux::check_input(&movie, None, |_, index| index != 1).unwrap_err().code, "unsupported_codec");
}

#[test]
fn unknown_codecs_keep_their_size_and_rate() {
    let video = element(0xE0, &[uint(0xB0, 64), uint(0xBA, 48)].concat());
    let audio = element(0xE1, &[real(0xB5, 96000.0), uint(0x9F, 6), uint(0x6264, 24)].concat());
    let tracks = [entry(1, 1, "V_THEORA", &video), entry(2, 2, "A_DTS", &audio)];
    let blocks = [simple(1, 0, &[1]), simple(2, 0, &[1])];
    let movie = read_all(file(&[], &tracks, &[cluster(0, &blocks)])).unwrap();
    let [pictures, sound] = [0, 1].map(|index| &movie.tracks[index]);
    assert_eq!((&*pictures.codec, pictures.width, pictures.height), ("theora", Some(64), Some(48)));
    assert_eq!((&*sound.codec, sound.sample_rate, sound.channels), ("dts", Some(96000), Some(6)));
}

#[test]
fn high_rates_are_stated_by_a_box() {
    for rate in [44_100, 65_535, 96_000, 192_000] {
        let audio = element(0xE1, &[real(0xB5, rate as f64), uint(0x9F, 2), uint(0x6264, 16)].concat());
        let track = entry(1, 2, "A_PCM/INT/LIT", &audio);
        let movie = read_all(file(&[], &[track], &[cluster(0, &[simple(1, 0, &[1; 400])])])).unwrap();
        assert_eq!(movie.tracks[0].sample_rate, Some(rate));
        assert_eq!(movie.tracks[0].stsd_version, (rate > 65_535) as u8);
    }
}

#[test]
fn a_track_without_frames_can_be_copied() {
    let audio = element(0xE1, &[real(0xB5, 48000.0), uint(0x9F, 2)].concat());
    let video = element(0xE0, &[uint(0xB0, 64), uint(0xBA, 48)].concat());
    for (codec, more, name) in [
        ("A_AC3", &audio, "ac3"),
        ("A_EAC3", &audio, "eac3"),
        // Only a frame tells the layer.
        ("A_MPEG/L3", &audio, "mp4a.6b"),
        ("A_MPEG/L2", &audio, "mp4a.6b"),
        ("V_VP8", &video, "vp8"),
        ("V_VP9", &video, "vp9"),
    ] {
        let tracks = [picture(1, &[], &[]), entry(2, 1 + codec.starts_with('A') as u64, codec, more)];
        let movie = read_all(file(&[], &tracks, &[cluster(0, &[simple(1, 0, &[1])])])).unwrap();
        let track = &movie.tracks[1];
        assert_eq!((&*track.codec, track.samples.count()), (name, 0));
        assert!(crate::mux::check_input(&movie, None, |_, _| true).is_ok(), "{codec}");
        if codec.starts_with('A') {
            assert_eq!((track.sample_rate, track.channels), (Some(48000), Some(2)), "{codec}");
        }
    }
}

#[test]
fn a_tag_replaces_the_older_language() {
    for (older, tag, expected) in [
        (None, None, "eng"),
        (Some("ger"), None, "deu"),
        (None, Some("ja"), "jpn"),
        (Some("fre"), Some("pt-BR"), "por"),
        (None, Some("yue-HK"), "yue"),
        (Some("jpn"), Some("x-own"), "und"),
    ] {
        let more = [older.map(|code| element(0x22_B59C, code.as_bytes())), tag.map(|tag| element(0x22_B59D, tag.as_bytes()))];
        let track = sound(1, &more.into_iter().flatten().collect::<Vec<_>>().concat());
        let movie = read_all(file(&[], &[track], &[cluster(0, &[simple(1, 0, &[1; 200])])])).unwrap();
        let packed = expected.bytes().fold(0u16, |all, letter| all << 5 | (letter & 0x1F) as u16).to_be_bytes();
        let mdhd = crate::movie::find(&movie.tracks[0].mdia, b"mdhd").unwrap();
        assert_eq!(movie.moov[mdhd.end - 4..mdhd.end - 2], packed, "{older:?} {tag:?}");
    }
}

#[test]
fn no_text_deletes_the_others() {
    let track = entry(2, 17, "S_TEXT/UTF8", &[]);
    let text = |time: i16, text: &str| {
        element(0xA0, &[element(0xA1, &block(2, time, 0, text.as_bytes())), uint(0x9B, 100)].concat())
    };
    let blocks = [simple(1, 0, &[1]), text(0, "One"), text(100, "a\r\rb"), text(200, "5\n00:00:01,000 --> 00:00:02,000"), text(300, " ")];
    let movie = read_all(file(&[], &[picture(1, &[], &[]), track], &[cluster(0, &blocks)])).unwrap();
    let start = |content: &Vec<u8>| content[2..2 + content[1] as usize].to_vec();
    let expected = [&b"One"[..], b"a\nb", b"5\n00:00:01,000 --> 00:00:02,000"];
    assert_eq!(contents(&movie, 1).iter().map(start).collect::<Vec<_>>(), expected);
}

#[test]
fn texts_lie_over_the_picture_as_it_is_shown() {
    let turned = element(0x7670, &real(0x7675, 90.0));
    let text = element(0xA0, &[element(0xA1, &block(2, 0, 0, b"One")), uint(0x9B, 100)].concat());
    let tracks = [picture(1, &turned, &[]), entry(2, 17, "S_TEXT/UTF8", &[])];
    let movie = read_all(file(&[], &tracks, &[cluster(0, &[simple(1, 0, &[1]), text])])).unwrap();
    // The picture of 64 x 48 is shown with a width of 48.
    let (_, width, _) = movie.display(1).unwrap();
    assert_eq!(width, 48.0);
}

#[test]
fn impossible_numbers_lead_to_no_defect() {
    // Apple Lossless with a rate of 0, and then with the length 0.
    for (length, rate) in [(4096u32, 0u32), (0, 48000)] {
        let config = [&length.to_be_bytes()[..], &[0, 16, 40, 10, 14, 2, 0, 255], &[0; 8], &rate.to_be_bytes()].concat();
        let audio = element(0xE1, &[real(0xB5, 48000.0), uint(0x9F, 2)].concat());
        let track = entry(1, 2, "A_ALAC", &[audio, element(0x63A2, &config)].concat());
        let found = code(file(&[], &[track], &[cluster(0, &[simple(1, 0, &[1; 200])])]));
        assert_ne!(found, "internal_error", "{length} {rate}");
    }
    for duration in [1, 999, 1000, u64::MAX] {
        let blocks = [simple(1, 0, &[1]), simple(1, 40, &[2])];
        let found = code(file(&[], &[picture(1, &[], &uint(0x23_E383, duration))], &[cluster(0, &blocks)]));
        assert_ne!(found, "internal_error", "{duration}");
    }
    for rate in [0.0, -1.0, f64::NAN, f64::INFINITY, 1e300] {
        let audio = element(0xE1, &[real(0xB5, rate), uint(0x9F, 1), uint(0x6264, 16)].concat());
        let track = entry(1, 2, "A_PCM/INT/LIT", &audio);
        assert_ne!(code(file(&[], &[track], &[cluster(0, &[simple(1, 0, &[1; 200])])])), "internal_error", "{rate}");
    }
}

#[test]
fn long_tables_of_sizes_are_read() {
    // 40 frames of 30,000 bytes, whose sizes take 118 bytes each.
    let size = [vec![255; 30_000 / 255], vec![(30_000 % 255) as u8]].concat();
    let rest = [vec![39], size.repeat(39), vec![7; 40 * 30_000]].concat();
    let movie = read_all(file(&[], &[sound(1, &[])], &[cluster(0, &[element(0xA3, &block(1, 0, 0x82, &rest))])])).unwrap();
    assert_eq!(movie.tracks[0].samples.count(), 40 * 15_000);
}

#[test]
fn what_a_track_states_about_itself_is_reported() {
    let more = [uint(0x55AB, 1), uint(0x55AF, 1), uint(0x55AE, 0), uint(0x73C5, 77), uint(0x9C, 0), uint(0x4ABC, 1)].concat();
    // Which field comes first is not stated.
    let movie = read_all(file(&[], &[picture(1, &uint(0x9A, 1), &more)], &[cluster(0, &[simple(1, 0, &[1])])])).unwrap();
    let names = ["4ABC", "FlagCommentary", "FlagHearingImpaired", "Video/FlagInterlaced"];
    assert_eq!(movie.foreign.unwrap().left_out, names.map(|name| format!("Tracks/TrackEntry[0]/{name}")));
}

#[test]
fn the_order_of_the_fields_is_kept() {
    for (video, expected) in [
        ([uint(0x9A, 1), uint(0x9D, 6)].concat(), Some([2, 6])),
        ([uint(0x9A, 1), uint(0x9D, 9)].concat(), Some([2, 9])),
        (uint(0x9A, 2), Some([1, 0])),
        (Vec::new(), None),
    ] {
        let movie = read_all(file(&[], &[picture(1, &video, &[])], &[cluster(0, &[simple(1, 0, &[1])])])).unwrap();
        let entry = &movie.moov[movie.tracks[0].entries[0].1.clone()];
        let found = entry.windows(4).position(|typ| typ == b"fiel").map(|at| [entry[at + 4], entry[at + 5]]);
        assert_eq!(found, expected);
        assert!(movie.foreign.unwrap().left_out.is_empty());
    }
}

/// RFC 9559: that much of the samples is dropped when they are decoded, and it is
/// subtracted from the times.
#[test]
fn the_start_that_is_hidden_is_hidden_wherever_the_sound_begins() {
    for (time, expected) in [(0, vec![(180, 20)]), (20, vec![(20, -1), (180, 20)]), (70, vec![(70, -1), (180, 20)])] {
        let track = sound(1, &uint(0x56AA, 20_000_000));
        let blocks = [0, 100].map(|later| simple(1, time + later, &[1; 200]));
        let movie = read_all(file(&[], &[track], &[cluster(0, &blocks)])).unwrap();
        assert_eq!(edits(&movie, 0), expected, "{time}");
    }
}

#[test]
fn the_last_frame_of_sound_is_as_long_as_the_others() {
    // Writers state how much of it is heard, and how much is not.
    let last = element(0xA0, &[element(0xA1, &block(1, 200, 0, &[1])), uint(0x9B, 30), element(0x75A2, &70_000_000u64.to_be_bytes())].concat());
    let track = entry(1, 2, "A_DTS", &element(0xE1, &[real(0xB5, 1000.0), uint(0x9F, 1)].concat()));
    let movie = read_all(file(&[], &[track], &[cluster(0, &[simple(1, 0, &[1]), simple(1, 100, &[1]), last])])).unwrap();
    assert_eq!(movie.tracks[0].samples.length(), 300);
    assert_eq!(edits(&movie, 0), [(230, 0)]);
}

#[test]
fn sound_of_which_nothing_is_played_is_silent() {
    let blocks = [simple(1, 0, &[1]), simple(2, 0, &[1; 200])];
    let tracks = [picture(1, &[], &[]), sound(2, &uint(0x56AA, 500_000_000))];
    let movie = read_all(file(&[], &tracks, &[cluster(0, &blocks)])).unwrap();
    let edits = movie.tracks[1].edits.as_ref().unwrap();
    assert!(edits.iter().all(|edit| edit.media_time == -1), "{}", edits.len());
}

#[test]
fn files_that_play_otherwise_than_they_seem_to_are_refused() {
    let one = || [cluster(0, &[simple(1, 0, &[1; 200])])];
    let with = |rest: &[Vec<u8>]| code(file(&[], &[sound(1, &[])], rest));
    assert_eq!(with(&one()), "");
    assert_eq!(with(&[element(CHAPTERS, &element(0x45B9, &uint(0x45DD, 1))), one().concat()]), "unsupported_combination");
    assert_eq!(with(&[cluster(0, &[element(0xA3, &block(1, 0, 0x88, &[1; 200]))])]), "unsupported_combination");
    let changed = [element(0xA1, &block(1, 0, 0, &[1; 200])), element(0xA4, &[1])].concat();
    assert_eq!(with(&[cluster(0, &[element(0xA0, &changed)])]), "unsupported_combination");
    let twice = file(&[], &[sound(1, &[])], &one());
    assert_eq!(code([twice.clone(), twice].concat()), "unsupported_combination");
    let encrypted = element(0x6D80, &element(0x6240, &uint(0x5033, 1)));
    let movie = read_all(file(&[], &[sound(1, &encrypted)], &one())).unwrap();
    assert_eq!(crate::mux::check_input(&movie, None, |_, _| true).unwrap_err().code, "unsupported_combination");
}

#[test]
fn damaged_files_are_refused() {
    let track = [sound(1, &[])];
    let blocks = |blocks: &[Vec<u8>]| code(file(&[], &track, &[cluster(0, blocks)]));
    // A block of an unknown track, one that is too short, and one in front of the time.
    assert_eq!(blocks(&[simple(2, 0, &[1; 200])]), "invalid_bitstream");
    assert_eq!(blocks(&[element(0xA3, &[0x81, 0])]), "invalid_bitstream");
    assert_eq!(code(file(&[], &track, &[element(CLUSTER, &simple(1, 0, &[1; 200]))])), "invalid_header");
    assert_eq!(code(file(&[], &[sound(1, &[]), sound(1, &[])], &[])), "invalid_header");
    assert_eq!(code(file(&uint(0x2A_D7B1, 0), &track, &[])), "invalid_header");
    assert_eq!(code([head("matroska"), element(SEGMENT, &info(&[]))].concat()), "missing_required_box");
    assert_eq!(code(head("matroska")), "missing_required_box");
    // Another kind of document is not this format.
    assert!(!is_matroska(&Input::from(head("example"))).unwrap());
}

#[test]
fn a_wrong_checksum_and_unknown_elements_are_noticed() {
    let tracks = sound(1, &[]);
    let crc = |flip: u8| {
        // The checksum of RFC 8794, computed bit by bit.
        let mut value = !0u32;
        for byte in &tracks {
            value ^= *byte as u32;
            (0..8).for_each(|_| value = if value & 1 == 1 { value >> 1 ^ 0xEDB8_8320 } else { value >> 1 });
        }
        let mut bytes = (!value).to_le_bytes();
        bytes[2] ^= flip;
        element(0xBF, &bytes)
    };
    let unknown = [uint(0xA7, 0), element(0xA9, &[1]), simple(1, 0, &[1; 200])];
    let with = |flip| file(&[], &[crc(flip), tracks.clone()], &[cluster(0, &unknown)]);
    assert_eq!(read_all(with(0)).unwrap().foreign.unwrap().left_out, ["Cluster/A9"]);
    assert_eq!(code(with(1)), "invalid_header");
}

/// Whatever a byte of the file is changed to, the answer is a movie or an error.
#[test]
fn no_changed_byte_leads_to_a_crash() {
    let text = element(0xA0, &[element(0xA1, &block(3, 0, 0, b"text")), uint(0x9B, 50)].concat());
    let laced = element(0xA3, &block(1, 10, 0x86, &[2, 0x84, 0x5F, 0xFD, 1, 1, 1, 1, 2, 2, 3, 3, 3, 3]));
    let tracks = [sound(1, &uint(0x56AA, 5_000_000)), picture(2, &[], &uint(0x23_E383, 40_000_000)), entry(3, 17, "S_TEXT/UTF8", &[])];
    let blocks = [simple(1, 0, &[1; 20]), laced, simple(2, 0, &[1]), simple(2, 80, &[2]), simple(2, 40, &[3]), text];
    let chapter = element(CHAPTERS, &element(0x45B9, &element(0xB6, &uint(0x91, 5))));
    let d = file(&[], &tracks, &[chapter, cluster(0, &blocks)]);
    assert!(read_all(d.clone()).is_ok());
    for at in 0..d.len() {
        for value in [0, 1, 0x3F, 0x40, 0x7F, 0x80, 0xFE, 0xFF, d[at] ^ 1, d[at] ^ 0x10] {
            let mut d = d.clone();
            d[at] = value;
            let _ = read_all(d);
        }
        let _ = read_all(d[..at].to_vec());
    }
}
