use super::*;
use crate::chapters::{self, Mark};
use crate::movie::Sample;
use crate::test_files::*;

fn open(files: &[&[u8]]) -> Vec<Movie> {
    files.iter().map(|content| Movie::open(TestFile::new(content).path()).unwrap()).collect()
}

/// The plan of remux: everything, unchanged.
fn everything(inputs: &[Movie]) -> Plan<'_> {
    let clock = Clock::new(inputs[0].timescales());
    let to = length(&inputs[0], clock);
    let part = |track: usize| Part {
        input: 0,
        track,
        samples: 0..inputs[0].tracks[track].samples.count(),
        from: 0,
        to,
        at: 0,
        hold: false,
        closed: true,
    };
    let tracks = (0..inputs[0].tracks.len()).map(|t| vec![part(t)]).collect();
    Plan { inputs, clock, tracks, whole: true, sound: false, faststart: true, names: Names::Numbered }
}

/// The plan of join: all inputs one after another.
fn joined(inputs: &[Movie]) -> Plan<'_> {
    let clock = Clock::new(inputs.iter().flat_map(|m| m.timescales()));
    let lengths: Vec<i128> = inputs.iter().map(|m| length(m, clock)).collect();
    let part = |input: usize, track: usize| Part {
        input,
        track,
        samples: 0..inputs[input].tracks[track].samples.count(),
        from: 0,
        to: lengths[input],
        at: lengths[..input].iter().sum(),
        hold: inputs[input].tracks[track].kind == "video" && input + 1 < inputs.len(),
        closed: input + 1 == inputs.len(),
    };
    let tracks = (0..inputs[0].tracks.len()).map(|t| (0..inputs.len()).map(|i| part(i, t)).collect()).collect();
    Plan { inputs, clock, tracks, whole: false, sound: false, faststart: true, names: Names::Indexed }
}

/// Write the file of a plan. Returns it with its content.
fn written(plan: &Plan) -> R<(Movie, Vec<u8>, Written)> {
    let file = TestFile::new(&[]);
    let written = write(plan, file.path(), true)?;
    Ok((Movie::open(file.path())?, file.read(), written))
}

/// The digests of the samples that a plan takes from its inputs.
fn digests(plan: &Plan) -> Vec<String> {
    let digest = |parts: &Vec<Part>| {
        let mut digest = Digest::new();
        for part in parts {
            let mut places = plan.source(part).samples.places(part.samples.clone());
            let count = part.samples.len();
            read_samples(&plan.inputs[part.input], &mut places, count, &mut digest, None, |_| Ok(())).unwrap();
        }
        digest.finish()
    };
    plan.tracks.iter().map(digest).collect()
}

/// The names of the checks that `content` fails as the output of `plan`.
/// Empty if it passes.
fn failed_checks(plan: &Plan, content: &[u8], size: usize) -> Vec<String> {
    failed_checks_without(plan, content, size, &[])
}

/// The same if the writer has left out the boxes `dropped` of the first input.
fn failed_checks_without(plan: &Plan, content: &[u8], size: usize, dropped: &[&str]) -> Vec<String> {
    let file = TestFile::new(content);
    let dropped: Vec<String> = dropped.iter().map(|path| path.to_string()).collect();
    let output = verify::readable(Movie::open(file.path()));
    match output.and_then(|output| verify::verify(plan, &output, size as u64, &digests(plan), &dropped)) {
        Ok(_) => Vec::new(),
        Err(e) => {
            assert_eq!((e.category.as_str(), e.code.as_str()), ("verification_failed", "mismatch"), "{}", e.message);
            let names = e.message.strip_prefix("verification checks failed: ");
            names.map_or(vec!["unreadable".to_string()], |names| names.split(", ").map(str::to_string).collect())
        }
    }
}

/// When the output plays which sample of a track, in units of `timescale`.
fn shown(movie: &Movie, track: usize, timescale: u32) -> Vec<(usize, i128, i128)> {
    let clock = movie.clock;
    let units = |t| clock.units(t, timescale);
    movie.timeline(track, clock).shown().map(|s| (s.sample, units(s.start), units(s.end))).collect()
}

fn code(result: R<(Movie, Vec<u8>, Written)>) -> (String, String) {
    result.err().map(|e| (e.code, e.message)).unwrap_or_default()
}

/// The positions behind the types of all boxes `typ`.
fn inside(content: &[u8], typ: &[u8; 4]) -> Vec<usize> {
    (4..content.len() - 4).filter(|&i| content[i..].starts_with(typ)).map(|i| i + 4).collect()
}

/// `content` with another number at the position `at`.
fn changed(content: &[u8], at: usize, difference: i32) -> Vec<u8> {
    let mut content = content.to_vec();
    let value = i32::from_be_bytes(content[at..at + 4].try_into().unwrap()).wrapping_add(difference);
    content[at..at + 4].copy_from_slice(&value.to_be_bytes());
    content
}

/// The fragments of a file with one track, `per` samples each.
fn fragmented(track: &TestTrack, per: usize) -> Vec<u8> {
    let mut file = initialization(&[track.clone()], &[[1, 0, 0, 0]]);
    let mut time = 0;
    for first in (0..track.samples.len()).step_by(per) {
        let range = first..(first + per).min(track.samples.len());
        let row = |s: &Stated| words(&[s.duration, s.size, if s.sync { 0 } else { 0x1_0000 }, s.shift as u32]);
        let rows: Vec<u8> = track.samples[range.clone()].iter().flat_map(row).collect();
        let build = |size: u32| {
            let run = [words(&[range.len() as u32, size + 8]), rows.clone()].concat();
            let boxes = [full(b"tfhd", 0, 0x2_0000, &words(&[1])), full(b"tfdt", 0, 0, &words(&[time]))].concat();
            vec![boxed(b"traf", &[boxes, full(b"trun", 0, 0xF01, &run)].concat())]
        };
        file.extend(moof(build));
        file.extend(boxed(b"mdat", &range.clone().flat_map(|i| track.payload(i)).collect::<Vec<_>>()));
        time += track.samples[range].iter().map(|s| s.duration).sum::<u32>();
    }
    file
}

#[test]
fn a_copy_has_the_samples_and_times_of_its_input() {
    let late = TestTrack { edits: vec![(4800, -1, NORMAL), (6 * 1024, 0, NORMAL)], ..sound(6) };
    let progressive = progressive(&[video(8), late]);
    for content in [progressive, fragmented(&video(8), 3)] {
        let inputs = open(&[&content]);
        let (output, bytes, written) = written(&everything(&inputs)).unwrap();
        assert!(!output.fragmented && output.faststart() && written.not_carried_over.is_empty());
        assert_eq!(output.unreferenced_bytes(), 0);
        assert_eq!(bytes.len() as u64, written.size);
        for (i, (a, b)) in inputs[0].tracks.iter().zip(&output.tracks).enumerate() {
            let plain = |s: Sample| Sample { offset: 0, ..s };
            assert_eq!(a.samples.iter().map(plain).collect::<Vec<_>>(), b.samples.iter().map(plain).collect::<Vec<_>>());
            assert_eq!(shown(&inputs[0], i, 48000), shown(&output, i, 48000));
        }
    }
}

#[test]
fn a_file_written_wrongly_is_rejected() {
    let inputs = open(&[&progressive(&[video(8), sound(6)])]);
    let plan = everything(&inputs);
    let (_, good, _) = written(&plan).unwrap();
    assert!(failed_checks(&plan, &good, good.len()).is_empty());

    // The box, its number, the position in it, what is added, and the checks
    // that have to notice it.
    let cases: [(&[u8; 4], usize, usize, i64, &[&str]); 20] = [
        (b"stco", 0, 8, 4, &["track0.payload_digest"]),
        (b"stco", 1, 8, -1, &["track1.payload_digest"]),
        (b"stsz", 0, 12, 1, &["track0.payload_digest", "track0.sample_table"]),
        (b"stts", 0, 12, 1, &["track0.sample_table", "track0.presentation"]),
        (b"ctts", 0, 12, 512, &["track0.sample_table", "track0.presentation"]),
        (b"stss", 0, 12, 1, &["track0.sample_table"]),
        (b"elst", 0, 8, -960, &["track0.presentation"]),
        // The media ends before that time.
        (b"elst", 0, 8, 960, &["header_times"]),
        (b"elst", 0, 12, 512, &["track0.presentation"]),
        (b"mvhd", 0, 12, 1, &["track0.presentation"]),
        (b"mvhd", 0, 16, 1, &["header_times"]),
        (b"tkhd", 1, 20, 1, &["header_times"]),
        (b"mdhd", 1, 12, 1, &["track1.presentation"]),
        (b"mdhd", 1, 16, 1, &["header_times"]),
        (b"tkhd", 0, 40, -1, &["carried_boxes"]),
        (b"hdlr", 1, 8, 1, &["stream1.codec_type"]),
        (b"avcC", 0, 8, 1, &["track0.sample_entries"]),
        // The first one is a brand in `ftyp`.
        (b"avc1", 1, 24, 1 << 16, &["stream0.width", "track0.sample_entries"]),
        (b"mdat", 0, 0, 1, &["track0.payload_digest"]),
        (b"ftyp", 0, 0, 1, &["file_type"]),
    ];
    for (typ, number, at, difference, expected) in cases {
        let at = inside(&good, typ)[number] + at;
        let failed = failed_checks(&plan, &changed(&good, at, difference as i32), good.len());
        for name in expected {
            assert!(failed.iter().any(|f| f == name), "{} {number} {at}: {failed:?}", String::from_utf8_lossy(typ));
        }
    }

    // Without its edit list, the first picture appears later.
    let mut bad = good.clone();
    let at = inside(&bad, b"edts")[0] - 4;
    bad[at..at + 4].copy_from_slice(b"free");
    assert!(failed_checks(&plan, &bad, good.len()).contains(&"track0.presentation".to_string()));
    // A file that is longer or shorter than what was written.
    assert_eq!(failed_checks(&plan, &[&good[..], &boxed(b"free", &[])].concat(), good.len()), ["output_size"]);
    assert_eq!(failed_checks(&plan, &good[..good.len() - 1], good.len()), ["unreadable"]);
    // `moov` at the wrong end.
    let behind = Plan { faststart: false, ..everything(&inputs) };
    assert_eq!(failed_checks(&behind, &good, good.len()), ["faststart"]);

    // A last sample that lasts longer is right in a cut, but not in a copy.
    let mut track = video(8);
    track.samples[7].duration = 600;
    let inputs = open(&[&progressive(&[track])]);
    let plan = everything(&inputs);
    let (_, good, _) = written(&plan).unwrap();
    let longer = changed(&good, inside(&good, b"stts")[0] + 20, 1);
    assert!(failed_checks(&plan, &longer, good.len()).contains(&"track0.sample_table".to_string()));
}

/// Whatever single byte of a written file is wrong, the verification notices
/// it.
#[test]
fn every_wrong_byte_is_found() {
    // Its start is stated without the sample groups that belong to that.
    let late = TestTrack { edits: vec![(4800, -1, NORMAL), (2 * 1024, 1024, NORMAL)], ..sound(3) };
    let groups = [full(b"sgpd", 1, 0, &[&b"test"[..], &words(&[2, 1]), &[7, 7]].concat()), assigned(4)].concat();
    let pictures = TestTrack { more: [full(b"cslg", 0, 0, &[0; 20]), groups].concat(), ..video(4) };
    let mut content = progressive(&[pictures, late]);
    let marks = [0, 1_000_000].map(|start| Mark { start, title: b"part" });
    let marks = boxed(b"chpl", &chapters::written(&marks).unwrap());
    insert(&mut content, &[b"moov"], &[metadata(&[item("iTunNORM", "7"), smpb(1024, 0, 2048)]), marks].concat());
    let inputs = open(&[&content, &content]);
    for (plan, dropped) in [(everything(&inputs[..1]), &[][..]), (joined(&inputs), &[SMPB])] {
        let (_, good, _) = written(&plan).unwrap();
        assert!(failed_checks_without(&plan, &good, good.len(), dropped).is_empty());
        let mut missed = Vec::new();
        for at in 0..good.len() {
            for change in [0x01, 0x80, 0xFF] {
                let mut bad = good.clone();
                bad[at] ^= change;
                if failed_checks_without(&plan, &bad, good.len(), dropped).is_empty() {
                    missed.push((at, change));
                }
            }
        }
        let describe = |&(at, change): &(usize, u8)| {
            let near = &good[at.saturating_sub(24)..at];
            format!("{at} ^{change:02x} behind {:?}", String::from_utf8_lossy(near))
        };
        let missed: Vec<String> = missed.iter().map(describe).collect();
        assert!(missed.is_empty(), "{} missed:\n{}", missed.len(), missed.join("\n"));
    }
}

/// An `sbgp` box that assigns all samples but the first to a description.
fn assigned(count: u32) -> Vec<u8> {
    full(b"sbgp", 0, 0, &[&b"test"[..], &words(&[2, 1, 0, count - 1, 1])].concat())
}

/// Sound whose encoder put one frame in front, and whose last frame is not
/// full.
fn clip() -> TestTrack {
    TestTrack { edits: vec![(9000, 1024, NORMAL)], ..sound(10) }
}

#[test]
fn joined_sound_stays_where_the_inputs_have_it() {
    let content = progressive(&[clip()]);
    let inputs = open(&[&content[..]; 20]);
    let (output, _, written) = written(&joined(&inputs)).unwrap();
    let shown = shown(&output, 0, 48000);
    for i in 0..20 {
        // Frame 1 of each clip begins exactly when the clip does.
        let first = shown.iter().find(|s| s.0 == i * 10 + 1).unwrap();
        assert_eq!((first.1, first.2), (i as i128 * 9000, i as i128 * 9000 + 1024));
    }
    assert_eq!((shown.last().unwrap().2, written.streams[0].duration), (180000, 3.75));
    assert_eq!(output.tracks[0].edits.as_ref().unwrap().len(), 20);
}

#[test]
fn a_shorter_track_leaves_a_gap_and_the_last_picture_stays() {
    // Pictures for 8 x 512 / 15360 = 0.267 s, sound for 0.4 s from 0.1 s on.
    let late = TestTrack { edits: vec![(4800, -1, NORMAL), (19200, 0, NORMAL)], ..sound(20) };
    let content = progressive(&[video(8), late]);
    let inputs = open(&[&content, &content]);
    let (output, ..) = written(&joined(&inputs)).unwrap();
    let pictures = shown(&output, 0, 48000);
    // The last picture of the first input stays until 0.5 s.
    assert_eq!((pictures[7], pictures[8]), ((7, 7 * 1600, 24000), (8, 24000, 25600)));
    let sound = shown(&output, 1, 48000);
    let second = sound.iter().position(|s| s.0 == 20).unwrap();
    assert_eq!((sound[0].1, sound[second - 1].2, sound[second].1), (4800, 24000, 28800));
}

#[test]
fn inputs_that_state_other_bit_rates_can_be_joined() {
    let other = TestTrack { entries: vec![mp4a(96000)], ..clip() };
    let inputs = open(&[&progressive(&[clip()]), &progressive(&[other])]);
    assert!(differences((&inputs[0], 0), (&inputs[1], 0)).is_empty());
    let (output, bytes, _) = written(&joined(&inputs)).unwrap();
    let bits = output.tracks[0].samples.bytes(0..20) * 8 * 48000 / 20480;
    assert_eq!(inside(&bytes, b"esds").len(), 1);
    let at = inside(&bytes, b"esds")[0] + 4 + 5 + 7;
    assert_eq!(bytes[at..at + 8], words(&[128000, bits as u32]));

    let differ = |entry: Vec<u8>| {
        let track = TestTrack { entries: vec![entry], ..video(8) };
        let other = open(&[&progressive(&[track])]);
        differences((&open(&[&progressive(&[video(8)])])[0], 0), (&other[0], 0))
    };
    assert_eq!(differ(avc1(&SPS, &[0x68, 0xC0, 9, 9])), ["avc1/avcC"]);
    assert!(differ(avc1(&SPS, &PPS)).is_empty());
}

/// A track of FLAC whose STREAMINFO states sizes of frames, a number of samples and an MD5.
fn flac(seed: u8) -> TestTrack {
    let info = [&[16, 0, 16, 0, 0, 1, seed, 0, 2, seed, 0x0B, 0xB8, 0x02, 0xF1][..], &[0, 0, 80, seed], &[seed; 16]].concat();
    let fields = [&[0, 0, 0, 0, 0, 0, 0, 1][..], &[0; 8], &[0, 2, 0, 16, 0, 0, 0, 0, 0xBB, 0x80, 0, 0]].concat();
    let config = boxed(b"dfLa", &[&[0, 0, 0, 0, 0x80, 0, 0, 34][..], &info].concat());
    TestTrack { entries: vec![boxed(b"fLaC", &[fields, config].concat())], ..clip() }
}

#[test]
fn flac_states_the_totals_of_what_it_contains_or_none() {
    let inputs = open(&[&progressive(&[flac(7)]), &progressive(&[flac(9)])]);
    assert!(differences((&inputs[0], 0), (&inputs[1], 0)).is_empty());
    let stated = |plan: &Plan| {
        let bytes = written(plan).unwrap().1;
        let at = inside(&bytes, b"dfLa")[0] + 8;
        bytes[at..at + 34].to_vec()
    };
    let whole = stated(&everything(&inputs[..1]));
    assert_eq!((&whole[4..10], &whole[13..]), (&[0, 1, 7, 0, 2, 7][..], &[&[0xF1, 0, 0, 80, 7][..], &[7; 16]].concat()[..]));
    let unknown = [&whole[..4], &[0; 6], &whole[10..13], &[0xF0], &[0; 20]].concat();
    assert_eq!(stated(&joined(&inputs)), unknown);
    let mut less = everything(&inputs[..1]);
    less.whole = false;
    less.tracks[0][0].samples.end -= 1;
    less.tracks[0][0].to = less.clock.ticks(1024, 48000);
    assert_eq!(stated(&less), unknown);

    // What is needed to decode the frames still has to be the same.
    let mut other = flac(7);
    let at = other.entries[0].len() - 34;
    other.entries[0][at] = 8;
    assert_eq!(differences((&inputs[0], 0), (&open(&[&progressive(&[other])])[0], 0)), ["fLaC/dfLa"]);
}

/// A sample with these NAL units in front of the picture.
fn picture(units: &[&[u8]]) -> Vec<u8> {
    let sized = |unit: &&[u8]| [&(unit.len() as u32).to_be_bytes()[..], *unit].concat();
    units.iter().chain([&&[0x65u8, 1, 2, 3][..]]).flat_map(sized).collect()
}

/// A track with one sync sample per entry of `samples`.
fn pictures_with(samples: &[Vec<u8>]) -> Vec<u8> {
    let stated = |s: &Vec<u8>| Stated { size: s.len() as u32, duration: 512, shift: 0, sync: true };
    let track = TestTrack { samples: samples.iter().map(stated).collect(), edits: Vec::new(), ..video(0) };
    let mut file = progressive(&[track]);
    let at = inside(&file, b"mdat")[0];
    let data = samples.concat();
    file[at..at + data.len()].copy_from_slice(&data);
    file
}

#[test]
fn parameter_sets_of_one_input_must_not_reach_the_next_one() {
    let other = [0x68, 0xC0, 8, 8];
    let plain = pictures_with(&[picture(&[]), picture(&[])]);
    let same = pictures_with(&[picture(&[]), picture(&[&PPS])]);
    let changed = pictures_with(&[picture(&[]), picture(&[&other])]);
    let own = pictures_with(&[picture(&[&SPS, &PPS]), picture(&[&other])]);
    let join = |files: &[&[u8]]| code(written(&joined(&open(files))));
    assert_eq!(join(&[&plain, &plain]).0, "");
    assert_eq!(join(&[&same, &plain]).0, "");
    assert_eq!(join(&[&changed, &own]).0, "");
    // The pictures of `plain` need the set in the sample entry.
    let (error, message) = join(&[&plain, &changed, &plain]);
    assert_eq!(error, "incompatible_streams");
    assert!(message.starts_with("input 2 track 0: parameter_sets mismatch"), "{message}");
    // The picture with the other set is shorter than the one in front of it.
    let long = pictures_with(&[picture(&[&PPS, &PPS, &PPS]), picture(&[&other])]);
    assert_eq!(join(&[&long, &plain]).0, "incompatible_streams");
}

#[test]
fn samples_are_copied_byte_by_byte_whatever_their_size() {
    let block = BLOCK as usize;
    for sizes in [vec![7, 2 * block + 5, 9, 5, 5], vec![block / 3; 11], vec![5; 1000]] {
        let sample = |(n, &size): (usize, &usize)| (0..size).map(|i| (i / 7919 + i + n) as u8).collect::<Vec<u8>>();
        let samples: Vec<Vec<u8>> = sizes.iter().enumerate().map(sample).collect();
        let inputs = open(&[&pictures_with(&samples)]);
        let (output, bytes, _) = written(&everything(&inputs)).unwrap();
        let copied = output.tracks[0].samples.iter().map(|s| &bytes[s.offset as usize..][..s.size as usize]);
        assert!(copied.eq(samples.iter().map(|sample| &sample[..])));
        // No more than the samples asked for.
        let (mut places, mut read) = (inputs[0].tracks[0].samples.places(1..sizes.len()), Vec::new());
        for count in [1, sizes.len() - 3] {
            let then = |bytes: &[u8]| Ok(read.extend_from_slice(bytes));
            read_samples(&inputs[0], &mut places, count, &mut Digest::new(), None, then).unwrap();
        }
        assert!(read == samples[1..samples.len() - 1].concat());
    }
}

#[test]
fn samples_keep_their_sample_entry() {
    let entries = vec![avc1(&SPS, &PPS), avc1(&SPS, &[0x68, 0xC0, 8, 8])];
    let content = progressive(&[TestTrack { entries, second_from: 4, ..video(8) }]);
    let inputs = open(&[&content, &content]);
    let entries = |movie: &Movie| movie.tracks[0].samples.iter().map(|s| s.entry).collect::<Vec<_>>();
    assert_eq!(entries(&inputs[0]), [0, 0, 0, 0, 1, 1, 1, 1]);
    let (output, ..) = written(&joined(&inputs)).unwrap();
    assert_eq!(entries(&output), [[0; 4], [1; 4], [0; 4], [1; 4]].concat());
    assert_eq!(output.tracks[0].entries.len(), 2);
}

#[test]
fn another_speed_is_carried_over_or_refused() {
    let track = TestTrack { edits: vec![(4800, 0, NORMAL / 2)], ..sound(10) };
    // The media of the second one ends before the edit does.
    for track in [track.clone(), TestTrack { edits: vec![(48000, 0, NORMAL / 2)], ..video(8) }] {
        let inputs = open(&[&progressive(&[track])]);
        let (output, ..) = written(&everything(&inputs)).unwrap();
        assert_eq!(output.tracks[0].edits, inputs[0].tracks[0].edits);
    }
    let (error, message) = code(written(&joined(&open(&[&progressive(&[track.clone()]), &progressive(&[sound(10)])]))));
    assert_eq!((error.as_str(), message.contains("another speed")), ("unsupported_edit_list", true));
    let fragments = open(&[&fragmented(&track, 3)]);
    assert_eq!(code(written(&everything(&fragments))).0, "unsupported_edit_list");
}

#[test]
fn an_edit_list_that_goes_beyond_the_media_stays() {
    let edits = vec![(4800, 0, NORMAL), (4800, 20000, NORMAL), (9600, 9000, NORMAL)];
    let inputs = open(&[&progressive(&[TestTrack { edits, ..sound(10) }])]);
    let (output, ..) = written(&everything(&inputs)).unwrap();
    assert_eq!(output.tracks[0].edits, inputs[0].tracks[0].edits);
    assert_eq!(output.tracks[0].samples.length(), 10240);
}

/// Pictures 4 to 7, with sound that starts inside a frame.
#[test]
fn a_range_is_played_from_its_start() {
    let inputs = open(&[&progressive(&[video(12), sound(20)])]);
    let clock = Clock::new(inputs[0].timescales());
    let (from, to) = (clock.ticks(4 * 512, 15360), clock.ticks(8 * 512, 15360));
    let part = |track, samples| vec![Part { input: 0, track, samples, from, to, at: 0, hold: false, closed: true }];
    // 6400 to 12800 units of the sound: frames 6 to 12, and one in front.
    let tracks = vec![part(0, 4..8), part(1, 5..13)];
    let plan = Plan { clock, tracks, whole: false, names: Names::Indexed, ..everything(&inputs) };
    let (output, ..) = written(&plan).unwrap();
    assert_eq!(shown(&output, 0, 48000), [(0, 0, 1600), (2, 1600, 3200), (1, 3200, 4800), (3, 4800, 6400)]);
    let sound = shown(&output, 1, 48000);
    assert_eq!((sound[0], *sound.last().unwrap()), ((1, 0, 768), (7, 5888, 6400)));

    // Without the frame that contains the start, the range is not complete.
    let tracks = vec![part(0, 4..8), part(1, 7..13)];
    let plan = Plan { clock, tracks, whole: false, names: Names::Indexed, ..everything(&inputs) };
    let (error, message) = code(written(&plan));
    assert_eq!(error, "mismatch");
    assert!(message.contains("stream[1].presentation"), "{message}");
}

/// The movie timescale cannot state all times exactly, and the pictures
/// begin less than one of its units before the end.
#[test]
fn a_piece_that_is_shorter_than_a_unit_can_be_missing() {
    let late = TestTrack { edits: vec![(4800, -1, NORMAL), (12800, 1024, NORMAL)], ..video(8) };
    let fine = TestTrack { timescale: u32::MAX, ..sound(4) };
    let inputs = open(&[&progressive(&[late, fine])]);
    let clock = Clock::new(inputs[0].timescales());
    let to = clock.ticks(4800, 48000) + 1;
    let part = |track, samples| vec![Part { input: 0, track, samples, from: 0, to, at: 0, hold: false, closed: true }];
    let tracks = vec![part(0, 0..1), part(1, 0..4)];
    let plan = Plan { clock, tracks, whole: false, names: Names::Indexed, ..everything(&inputs) };
    assert!(shown(&written(&plan).unwrap().0, 0, 48000).is_empty());

    // A unit of 0.2 s, and a piece that is not longer.
    let slow = Stated { size: 9, duration: 1, shift: 0, sync: true };
    let coarse = TestTrack { timescale: 5, samples: vec![slow; 3], edits: Vec::new(), ..sound(0) };
    let inputs = open(&[&progressive(&[coarse])]);
    let clock = Clock::new(inputs[0].timescales());
    let to = clock.ticks(9000, 48000);
    let tracks = vec![vec![Part { input: 0, track: 0, samples: 0..1, from: 0, to, at: 0, hold: false, closed: true }]];
    let plan = Plan { clock, tracks, whole: false, names: Names::Indexed, ..everything(&inputs) };
    assert_eq!(shown(&written(&plan).unwrap().0, 0, 48000), [(0, 0, 9000)]);
}

/// The edges of a piece are rounded. That must not hide that other samples are
/// played, even if each of them is shorter than what rounding can explain.
#[test]
fn short_samples_are_not_taken_for_a_rounded_edge() {
    let short = Stated { size: 2, duration: 1, shift: 0, sync: true };
    let single = TestTrack { samples: vec![short; 4000], ..sound(0) };
    let other = |timescale| TestTrack { timescale, ..sound(4) };
    // In the first file, only the start within the media is rounded, by less
    // than a sample. In the second one the length is rounded as well.
    for (tracks, more) in [(vec![other(u32::MAX)], 0), (vec![other(47999), other(47993)], 1)] {
        let inputs = open(&[&progressive(&[vec![single.clone()], tracks].concat())]);
        let clock = Clock::new(inputs[0].timescales());
        let (from, to) = (clock.ticks(500, 48000) + 1, clock.ticks(3500, 48000) + 1 + more);
        let part = |track, samples| vec![Part { input: 0, track, samples, from, to, at: 0, hold: false, closed: true }];
        let tracks = (0..inputs[0].tracks.len()).map(|t| part(t, if t == 0 { 500..3501 } else { 0..4 })).collect();
        let plan = Plan { clock, tracks, whole: false, names: Names::Indexed, ..everything(&inputs) };
        let (output, good, _) = written(&plan).unwrap();
        assert!(output.timescale == 48000 && failed_checks(&plan, &good, good.len()).is_empty());
        // The length and the start of what the only edit plays.
        let edit = inside(&good, b"elst")[0] + 8;
        for (at, difference) in [(edit, -10), (edit, -1500), (edit + 4, 5), (edit + 4, 1500)] {
            let failed = failed_checks(&plan, &changed(&good, at, difference), good.len());
            assert!(failed.contains(&"stream[0].presentation".to_string()), "{more} {difference}: {failed:?}");
        }
    }
}

/// Some players show a picture without a duration that appears when the last
/// edit ends, others do not. So an output must not contain one.
#[test]
fn a_last_picture_is_shown_by_all_players_or_by_none() {
    // The timescale of the pictures, whether the last one is shown, and what is
    // wrong: the length of the edit, or in the second entry the duration that
    // the picture has got.
    let cases = [
        (15360, true, b"elst", 8, -1),
        (15360, false, b"elst", 8, 1),
        (15360, false, b"stts", 20, -1),
        // It does not appear at a unit of the movie timescale.
        (15361, true, b"elst", 8, -2),
    ];
    // No timescale states the ends of these tracks exactly.
    let others = [47999, 47993].map(|timescale| TestTrack { timescale, ..sound(4) });
    for (timescale, closed, typ, at, difference) in cases {
        let mut track = TestTrack { timescale, ..video(4) };
        track.samples[3].duration = 0;
        let inputs = open(&[&progressive(&[&[track][..], &others].concat())]);
        let mut tracks = joined(&inputs).tracks;
        tracks[0][0].closed = closed;
        let plan = Plan { tracks, ..joined(&inputs) };
        let (output, good, _) = written(&plan).unwrap();
        let last = shown(&output, 0, timescale).last().map(|shown| (shown.0, shown.1));
        assert_eq!(last, Some(if closed { (3, 1536) } else { (1, 1024) }));
        assert!(failed_checks(&plan, &good, good.len()).is_empty());
        let failed = failed_checks(&plan, &changed(&good, inside(&good, typ)[0] + at, difference), good.len());
        assert!(failed.contains(&"stream[0].presentation".to_string()), "{timescale} {closed} {difference}: {failed:?}");
    }
}

/// No clock counts these timescales without rounding.
#[test]
fn times_that_no_clock_states_exactly_are_right() {
    let (movie, media) = (4_294_967_294u32, 4_294_967_295);
    for length in 47990..48010 {
        let pictures = TestTrack { timescale: media, edits: vec![(length, 0, NORMAL)], ..video(30) };
        let mut content = progressive(&[pictures, TestTrack { edits: vec![(length, 0, NORMAL)], ..sound(5) }]);
        let mvhd = inside(&content, b"mvhd")[0];
        content[mvhd + 12..mvhd + 16].copy_from_slice(&movie.to_be_bytes());
        let inputs = open(&[&content, &content, &content]);
        assert_ne!(Clock::new(inputs[0].timescales()).rate % media as i128, 0);
        written(&joined(&inputs)).unwrap();
    }
}

#[test]
fn what_cannot_be_used_is_named() {
    let groups = full(b"sbgp", 0, 0, &[&b"test"[..], &words(&[1, 9, 1])].concat());
    let more = [full(b"sdtp", 0, 0, &[0x20; 3]), groups, full(b"subs", 0, 0, &[0; 4])].concat();
    let content = progressive(&[TestTrack { more, ..video(4) }]);
    let inputs = open(&[&content, &content]);
    let stbl = "moov/trak[0]/mdia/minf/stbl";
    assert_eq!(written(&everything(&inputs[..1])).unwrap().2.not_carried_over, [format!("{stbl}/sdtp")]);
    let lost = written(&joined(&inputs)).unwrap().2.not_carried_over;
    let names = |input: usize| ["subs", "sbgp(test)", "sdtp"].map(|name| format!("input[{input}]/{stbl}/{name}"));
    assert_eq!(lost, [names(0), names(1)].concat());
}

/// Where files have the item `iTunSMPB`.
const SMPB: &str = "moov/udta/meta/ilst/----(iTunSMPB)";

/// Sound of 10,240 units with an item that states 8,000 as the recording, and
/// with another item.
fn with_item(tracks: &[TestTrack]) -> Vec<u8> {
    let mut content = progressive(tracks);
    insert(&mut content, &[b"moov"], &metadata(&[smpb(2112, 128, 8000), item("iTunNORM", "7")]));
    content
}

/// `iTunSMPB` states numbers of samples. They are wrong for other samples.
#[test]
fn the_item_of_itunes_is_only_copied_with_all_its_sound() {
    let has = |bytes: &[u8], name: &[u8]| !inside(bytes, name.try_into().unwrap()).is_empty();
    let inputs = open(&[&with_item(&[video(8), sound(10)]), &with_item(&[sound(10), sound(10)])]);

    let (output, bytes, result) = written(&everything(&inputs[..1])).unwrap();
    assert!(result.not_carried_over.is_empty() && has(&bytes, b"SMPB"));
    assert_eq!(shown(&output, 1, 48000), shown(&inputs[0], 1, 48000));
    // One of two tracks: the item could now seem to be about that one.
    for input in [&inputs[..1], &inputs[1..]] {
        let mut plan = everything(input);
        plan.tracks.truncate(1);
        let (output, bytes, result) = written(&plan).unwrap();
        assert_eq!(result.not_carried_over, [SMPB]);
        assert!(!has(&bytes, b"SMPB") && has(&bytes, b"NORM"));
        assert_eq!(shown(&output, 0, 48000), shown(&input[0], 0, 48000));
    }

    let content = with_item(&[sound(10)]);
    let inputs = open(&[&content, &content]);
    let plan = Plan { faststart: false, ..joined(&inputs) };
    let (output, bytes, result) = written(&plan).unwrap();
    assert_eq!(result.not_carried_over, [0, 1].map(|i| format!("input[{i}]/{SMPB}")));
    assert_eq!(output.tracks[0].edits.as_ref().unwrap().iter().map(|e| e.media_time).collect::<Vec<_>>(), [2112, 12352]);
    // The verification does not accept a file that still has the item, even if
    // that is declared.
    let mut bad = bytes.clone();
    insert(&mut bad, &[b"moov", b"udta", b"meta", b"ilst"], &smpb(2112, 128, 8000));
    assert_eq!(failed_checks(&plan, &bytes, bytes.len()), ["carried_boxes"]);
    assert!(failed_checks_without(&plan, &bytes, bytes.len(), &[SMPB]).is_empty());
    for dropped in [&[][..], &[SMPB]] {
        assert_eq!(failed_checks_without(&plan, &bad, bad.len(), dropped), ["carried_boxes"]);
    }
}

/// Apple's software takes an edit list of AAC as it is only together with the
/// sample groups `roll`. Without them it assumes that 2,112 samples of an
/// encoder follow.
#[test]
fn an_output_states_where_aac_begins_if_an_input_does() {
    let track = |edits: &[(u32, i32)], more: Vec<u8>| {
        let edits = edits.iter().map(|&(length, start)| (length, start, NORMAL)).collect();
        progressive(&[TestTrack { edits, more, ..sound(10) }])
    };
    // The distance that the output states for all samples, and the starts of
    // its edits in the media.
    let states = |movie: &Movie, bytes: &[u8]| {
        let track = &movie.tracks[0];
        let distance = inside(bytes, b"sgpd").first().map(|&at| i16::from_be_bytes([bytes[at + 16], bytes[at + 17]]));
        let is_for_all = track.groups.iter().all(|g| &g.typ == b"roll" && g.descriptions.runs() == [(20, 1)]);
        assert!(is_for_all && track.groups.len() == distance.iter().len());
        let starts = track.edits.iter().flatten().map(|e| e.media_time).collect::<Vec<_>>();
        (distance, starts)
    };
    let of = |first: &[u8], second: &[u8]| {
        let inputs = open(&[first, second]);
        let (output, bytes, result) = written(&joined(&inputs)).unwrap();
        assert!(result.not_carried_over.iter().all(|path| path.ends_with("(iTunSMPB)")), "{:?}", result.not_carried_over);
        states(&output, &bytes)
    };
    let nothing = track(&[], Vec::new());
    let edited = track(&[(9000, 1024)], Vec::new());
    let complete = track(&[(9000, 1024)], roll(10, 1));
    let whole = track(&[(10240, 0)], roll(10, 1));
    // What no input states stays open.
    assert_eq!(of(&nothing, &nothing), (None, vec![]));
    assert_eq!(of(&with_item(&[sound(10)]), &nothing), (Some(-1), vec![2112, 10240]));
    assert_eq!(of(&edited, &edited), (Some(-1), vec![1024, 11264]));
    assert_eq!(of(&nothing, &edited), (Some(-1), vec![0, 11264]));
    assert_eq!(of(&complete, &complete), (Some(-1), vec![1024, 11264]));
    assert_eq!(of(&complete, &nothing), (Some(-1), vec![1024, 10240]));
    // The greatest distance is enough for all.
    assert_eq!(of(&complete, &track(&[(9000, 1024)], roll(10, 3))), (Some(-3), vec![1024, 11264]));
    // The sound of the encoder is played as well if the edit list says so.
    assert_eq!(of(&whole, &whole), (Some(-1), vec![0]));

    // Files with fragments do not have the sample groups.
    let source = TestTrack { edits: vec![(19456, 1024, NORMAL)], ..sound(20) };
    let inputs = open(&[&fragmented(&source, 3)]);
    let (output, bytes, _) = written(&everything(&inputs)).unwrap();
    assert_eq!(states(&output, &bytes), (Some(-1), vec![1024]));
    // A copy of a file with tables is a copy.
    let source = TestTrack { edits: vec![(19456, 1024, NORMAL)], ..sound(20) };
    let inputs = open(&[&progressive(&[source])]);
    let (output, bytes, _) = written(&everything(&inputs)).unwrap();
    assert_eq!(states(&output, &bytes), (None, vec![1024]));

    // The verification notices each half of the statement that is missing.
    let inputs = open(&[&whole, &whole]);
    let plan = joined(&inputs);
    let (_, good, _) = written(&plan).unwrap();
    let mut bad = good.clone();
    let at = inside(&bad, b"edts")[0] - 4;
    bad[at..at + 4].copy_from_slice(b"free");
    assert_eq!(failed_checks(&plan, &bad, good.len()), ["stream[0].presentation"]);
    let inputs = open(&[&edited, &edited]);
    let plan = joined(&inputs);
    let (_, good, _) = written(&plan).unwrap();
    let failed = |change: &dyn Fn(&mut Vec<u8>)| {
        let mut bad = good.clone();
        change(&mut bad);
        failed_checks(&plan, &bad, good.len())
    };
    assert!(failed(&|_| ()).is_empty());
    let at = |typ: &[u8; 4]| inside(&good, typ)[0];
    for typ in [b"sgpd", b"sbgp"] {
        assert!(failed(&|bad| bad[at(typ) - 4..at(typ)].copy_from_slice(b"free")).contains(&"carried_boxes".to_string()));
    }
    assert_eq!(failed(&|bad| bad[at(b"sgpd") + 17] = 0xFE), ["carried_boxes"]);
    assert_eq!(failed(&|bad| bad[at(b"sbgp") + 19] = 0), ["stream[0].sample_table"]);
}

/// Damaged files can contain boxes at places where they have no meaning.
#[test]
fn a_header_at_another_place_is_not_read() {
    let more = [boxed(b"tkhd", &[0; 4]), boxed(b"mdia", &[1; 3])].concat();
    let content = progressive(&[TestTrack { more, ..video(4) }]);
    let inputs = open(&[&content, &content]);
    assert!(written(&everything(&inputs)).unwrap().2.not_carried_over.is_empty());
    let lost = written(&joined(&inputs)).unwrap().2.not_carried_over;
    assert_eq!((lost.len(), lost[0].as_str()), (4, "input[0]/moov/trak[0]/mdia/minf/stbl/tkhd"));
}

/// Times that do not fit into 32 bits.
#[test]
fn long_recordings_get_wide_fields() {
    let day = 86400 * 48000u32;
    let long = Stated { size: 9, duration: day, shift: 0, sync: true };
    let content = progressive(&[TestTrack { samples: vec![long; 3], ..sound(0) }]);
    let inputs = open(&[&content, &content]);
    assert_eq!(length(&inputs[0], inputs[0].clock), 3 * day as i128);
    let (output, bytes, _) = written(&joined(&inputs)).unwrap();
    assert_eq!(shown(&output, 0, 1).last(), Some(&(5, 5 * 86400, 6 * 86400)));
    for typ in [b"mvhd", b"tkhd", b"mdhd"] {
        assert_eq!(bytes[inside(&bytes, typ)[0]], 1, "{}", String::from_utf8_lossy(typ));
    }
}

#[test]
fn files_without_samples_and_encrypted_files_are_refused() {
    let check = |content: &[u8]| check_input(&open(&[content])[0], None, |_, _| true).err().map(|e| e.code).unwrap_or_default();
    assert_eq!(check(&initialization(&[video(0)], &[[1, 0, 0, 0]])), "no_samples");
    let mut encrypted = progressive(&[video(4)]);
    let at = inside(&encrypted, b"avc1").pop().unwrap() - 4;
    encrypted[at..at + 4].copy_from_slice(b"encv");
    assert_eq!(check(&encrypted), "unsupported_combination");
    assert_eq!(check(&progressive(&[video(4)])), "");
}

#[test]
fn a_file_is_replaced_only_on_demand_and_nothing_else_stays_behind() {
    let inputs = open(&[&progressive(&[video(4)])]);
    let file = TestFile::new(b"mine");
    let error = write(&everything(&inputs), file.path(), false).err().unwrap();
    assert_eq!((error.code.as_str(), file.read()), ("output_exists", b"mine".to_vec()));
    write(&everything(&inputs), file.path(), true).unwrap();
    assert!(Movie::open(file.path()).is_ok());
    let temporary = format!("{}.{}.part", file.path(), std::process::id());
    assert!(!std::path::Path::new(&temporary).exists());
}

#[test]
fn a_report_has_three_notations() {
    use report::{Item, Listing, Value};
    let items = vec![
        ("path", "a \"<b>\", c".into()),
        ("nothing", Value::Nothing.into()),
        ("next", Item::Object(vec![("one", 1usize.into()), ("two", Value::Nothing)])),
        ("rows", Item::Rows("row", vec![vec![("start", 0.5.into()), ("text", "x\ny".into())], vec![("start", 1.0.into()), ("text", Value::Nothing)]])),
        ("none", Item::Rows("row", Vec::new())),
        ("empty", Item::Object(Vec::new())),
        ("verified", true.into()),
    ];
    let listing = Listing { root: "test", items };
    assert_eq!(
        listing.text("json"),
        "{\n  \"path\": \"a \\\"<b>\\\", c\",\n  \"nothing\": null,\n  \"next\": { \"one\": 1, \"two\": null },\n  \"rows\": [\n    \
         { \"start\": 0.500000, \"text\": \"x\\ny\" },\n    { \"start\": 1.000000, \"text\": null }\n  ],\n  \"none\": [],\n  \"empty\": {},\n  \"verified\": true\n}\n"
    );
    let xml = listing.text("xml");
    assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<test path=\"a &quot;&lt;b&gt;&quot;, c\" verified=\"true\">\n    <next one=\"1\"/>\n"), "{xml}");
    assert!(xml.contains("    <rows>\n        <row start=\"0.500000\" text=\"x"), "{xml}");
    assert!(xml.ends_with("        <row start=\"1.000000\"/>\n    </rows>\n    <none>\n    </none>\n    <empty/>\n</test>\n"), "{xml}");
    let csv = "path,\"a \"\"<b>\"\", c\"\nnothing,\nnext.one,1\nnext.two,\nrow,0.500000,\"x\ny\"\nrow,1.000000,\nverified,true\n";
    assert_eq!(listing.text("csv"), csv);
}

#[test]
fn a_name_that_promises_another_format_is_refused() {
    let check = |output: &str| {
        let args = ["in.mp4", "--output", output].map(String::from);
        let options = command::Options::parse(&args, &["--output"], false).unwrap();
        options.check_output().err().map(|error| error.code).unwrap_or_default()
    };
    for name in ["a.vob", "a.WMV", "dir.mp4/a.flac", "a.b.m2ts", "dir\\a.mp2", ".wav"] {
        assert_eq!(check(name), "unsupported_output", "{name}");
    }
    for name in ["a.mp4", "a.m4a", "a.MOV", "a.mkv", "a.webm", "a.TS", "a.b.avi", "a.mxf", "dir.ts/a", "ts", "a.ts.part", "a.mp3", "a.h264", "a.unknown"] {
        assert_eq!(check(name), "", "{name}");
    }
}
