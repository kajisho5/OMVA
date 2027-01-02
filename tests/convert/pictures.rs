//! Pictures that are encoded again. Each picture of the inputs is a single grey, so
//! that it can be found again in the output.

use super::*;
use omva::h264::encode::{Encoder as Pictures, NewPicture, Request as Wish, Settings as Choices};
use omva::h264::{ColorInfo, DecodedFrame, Frames};
use omva::movie::Shown;
use omva::picture;
use omva::video::Config;

const SIZE: (u32, u32) = (64, 36);

/// The brightness of the picture `index`.
pub fn grey(index: usize) -> u8 {
    20 + 8 * (index % 20) as u8
}

/// How far the brightness of a picture can be off with the usual QP. Pictures that others
/// are not predicted from have a QP of 28, whose step is 16. A coefficient counts from five
/// sixths of it on, and the one for the mean is four times the mean.
pub const OFF: f64 = 3.4;

/// What the stream states.
#[derive(Clone, Copy, Default)]
pub struct Stream {
    pub color: ColorInfo,
    pub sample_aspect: Option<(u16, u16)>,
}

/// A track with `count` pictures of this size, in groups of four that are not shown in
/// the order in which they are decoded.
pub fn grey_track((width, height): (u32, u32), count: usize, stream: Stream) -> TestTrack {
    let Stream { color, sample_aspect } = stream;
    let rate = (30, 1);
    let wish = Wish { width, height, rate, is_rate_constant: true, qp: 20, key_interval: 4, color, sample_aspect };
    let settings = Choices::new(wish).unwrap();
    let mut encoder = Pictures::new(&settings, 0).unwrap();
    let luma = (width * height) as usize;
    // Each picture is predicted from the ones before, so that the samples can say that
    // they are shown in any order.
    let picture = |index| NewPicture { planes: [vec![grey(index); luma], vec![100; luma / 4], vec![100; luma / 4]], duration: 1, is_apart: true };
    let mut units: Vec<Vec<u8>> = Vec::new();
    let end = encoder.side_by_side(
        |push| (0..count).try_for_each(|index| push(picture(index), ())),
        |encoded, ()| Ok(encoded.data),
        |data| {
            units.push(data);
            Ok(())
        },
    );
    end.unwrap();
    let samples = pictures(count).into_iter().zip(&units).map(|(sample, unit)| Stated { size: unit.len() as u32, ..sample });
    let config = settings.config();
    TestTrack { entries: vec![entry(&config.sps[0], &config.pps[0], (width, height))], samples: samples.collect(), units, ..video(count) }
}

fn entry(sps: &[u8], pps: &[u8], (width, height): (u32, u32)) -> Vec<u8> {
    let mut entry = avc1(sps, pps);
    put(&mut entry, 32, width << 16 | height);
    entry
}

/// The sample entry with one more box in it.
pub fn with_box(mut track: TestTrack, typ: &[u8; 4], content: &[u8]) -> TestTrack {
    let entry = &mut track.entries[0];
    entry.extend(boxed(typ, content));
    let size = entry.len() as u32;
    put(entry, 0, size);
    track
}

/// Decode all samples of a track. The pictures come in the order of the samples.
pub fn decoded(movie: &Movie, track: usize) -> Vec<DecodedFrame> {
    let own = &movie.tracks[track];
    let units: Vec<_> = own.samples.iter().map(|sample| picture::access_unit(movie, &sample)).collect();
    let Config::H264(config) = picture::configuration(movie, own, 0).unwrap() else { panic!("not H.264") };
    Frames::new("h264", &config, units.into_iter(), own.timescale, None).unwrap().map(|frame| frame.unwrap()).collect()
}

/// The mean of the samples of a plane.
fn mean(frame: &DecodedFrame, plane: usize) -> f64 {
    let data = &frame.planes[plane].data;
    data.iter().map(|&sample| sample as f64).sum::<f64>() / data.len() as f64
}

/// The pictures as a movie shows them. No sample is shown twice.
pub fn seen(movie: &Movie, track: usize) -> Vec<((usize, f64, f64), DecodedFrame)> {
    let mut frames: Vec<_> = decoded(movie, track).into_iter().map(Some).collect();
    shown(movie, track).into_iter().map(|part| (part, frames[part.0].take().unwrap())).collect()
}

/// When a movie shows which pictures: the numbers of the samples, and the times in
/// seconds.
pub fn shown(movie: &Movie, track: usize) -> Vec<(usize, f64, f64)> {
    let line = movie.timeline(track, movie.clock);
    let read = |Shown { sample, start, end }| (sample, movie.clock.seconds(start), movie.clock.seconds(end));
    line.shown().map(read).collect()
}

/// The output shows the same pictures as the input at the same times, in this size.
fn check_pictures(input: &TestFile, output: &TestFile, size: (u32, u32)) {
    let [input, output] = [input, output].map(|file| Movie::open(file.path()).unwrap());
    let (expected, actual) = (shown(&input, 0), seen(&output, 0));
    assert_eq!((expected.len(), output.tracks[0].samples.count()), (actual.len(), actual.len()));
    // Times can be rounded to the timescale of the movie, and the last one is up to a
    // unit later.
    let unit = 1.01 / 48000.0;
    for (was, (is, frame)) in expected.iter().zip(&actual) {
        assert!((was.1 - is.1).abs() <= unit && (was.2 - is.2).abs() <= 2.0 * unit, "{was:?} became {is:?}");
        assert_eq!((frame.width, frame.height), size);
        let (level, expected) = (mean(frame, 0), grey(was.0) as f64);
        assert!((level - expected).abs() < OFF, "{was:?}: {level} instead of {expected}");
        assert!((mean(frame, 1) - 100.0).abs() < 1.5);
    }
    // Not every player knows negative offsets, or edits without a length.
    let track = &output.tracks[0];
    assert!(track.samples.iter().all(|sample| sample.shift >= 0));
    let end = track.edits.iter().flatten().map(|edit| edit.segment_duration).sum::<u64>() as f64 / output.timescale as f64;
    assert!(track.edits.is_none() || (end - actual[actual.len() - 1].0.2).abs() <= unit, "the edits end at {end}");
    let is_sync: Vec<bool> = output.tracks[0].samples.iter().map(|sample| sample.sync).collect();
    let syncs: Vec<f64> = actual.iter().filter(|shown| is_sync[shown.0.0]).map(|shown| shown.0.1).collect();
    let lengths = expected.iter().map(|shown| shown.2 - shown.1).fold(0.0, f64::max);
    assert!(syncs[0] == actual[0].0.1 && syncs.windows(2).all(|pair| pair[1] - pair[0] < 2.1 + lengths), "{syncs:?}");
}

#[test]
fn a_new_size_keeps_the_pictures_their_times_and_everything_else() {
    let input = TestFile::new(&progressive(&[grey_track(SIZE, 80, Stream::default()), sound(50)]));
    for (request, size, stated) in [
        (&["--size", "128x72"][..], (128, 72), "\"size\":\"128x72\", \"codec\":\"h264\", \"chroma\":\"4:2:0\", \"bits\":8, \"lossless\":false, \"qp\":22"),
        (&["--size", "32x"], (32, 18), "\"input_size\":\"64x36\", \"size\":\"32x18\""),
        (&["--size", "x20", "--qp", "10"], (36, 20), "\"size\":\"36x20\", \"codec\":\"h264\", \"chroma\":\"4:2:0\", \"bits\":8, \"lossless\":false, \"qp\":10"),
        (&["--qp", "18"], SIZE, "\"size\":\"64x36\", \"codec\":\"h264\", \"chroma\":\"4:2:0\", \"bits\":8, \"lossless\":false, \"qp\":18, \"quality\":null, \"pictures\":80, \"key_frames\":2"),
    ] {
        let (report, output) = succeed(&input, request);
        assert!(report.contains(stated), "{report}");
        assert!(report.contains("\"action\":\"encoded\", \"reason\":null"), "{report}");
        check_pictures(&input, &output, size);
        let [was, is] = [&input, &output].map(|file| Movie::open(file.path()).unwrap());
        assert_eq!(samples(&was, 1), samples(&is, 1));
        // The second key frame comes exactly two seconds after the first one.
        let keys: Vec<_> = (0..).zip(is.tracks[0].samples.iter()).filter(|(_, sample)| sample.sync).map(|(number, _)| number).collect();
        assert_eq!(keys, [0, 60]);
        // The header states the new size, or else what it stated before.
        let header = if size == SIZE { (320.0, 180.0) } else { (size.0 as f64, size.1 as f64) };
        let ([a, _, _, _, d, _, x, y, _], width, height) = is.display(0).unwrap();
        assert_eq!((a, d, x, y, (width, height)), (1.0, 1.0, 0.0, 0.0, header));
    }
}

/// The configuration record of High profile has four more bytes behind the parameter sets
/// (ISO/IEC 14496-15, §5.3.3.1.2): 4:2:0, 8 bits for luma and for chroma, and no extensions.
#[test]
fn the_configuration_record_is_complete() {
    let input = TestFile::new(&progressive(&[grey_track(SIZE, 8, Stream::default())]));
    let (_, output) = succeed(&input, &["--qp", "20"]);
    let content = output.read();
    let at = content.windows(4).position(|bytes| bytes == b"avcC").unwrap();
    let size = u32::from_be_bytes(content[at - 4..at].try_into().unwrap()) as usize;
    let record = &content[at + 4..at - 4 + size];
    assert_eq!(record[..2], [1, 100]);
    let set = |at: usize| at + 2 + u16::from_be_bytes([record[at], record[at + 1]]) as usize;
    // One sequence and two picture parameter sets.
    assert_eq!(record[5], 0xE1);
    let pictures = set(6);
    assert_eq!(record[pictures], 2);
    assert_eq!(record[set(set(pictures + 1))..], [0xFD, 0xF8, 0xF8, 0]);
}

/// Pauses, hidden and repeated pictures, and edits that end within a picture.
#[test]
fn the_times_of_every_edit_list_stay() {
    let mut random = Random(5);
    let track = grey_track((32, 18), 24, Stream::default());
    // In units of the movie, a picture lasts 1600.
    let length = 24 * 1600;
    for number in 0..120 {
        let mut track = track.clone();
        for sample in track.samples.iter_mut().filter(|_| number % 3 == 0) {
            // The pictures do not all last equally long. Their order can change.
            sample.duration = 300 + random.below(400) as u32;
        }
        track.edits.clear();
        for _ in 0..random.below(4) {
            if random.below(3) == 0 {
                track.edits.push((random.below(9000) as u32 + 1, -1, NORMAL));
            }
            let start = random.below(length - 2000);
            let end = start + 1 + random.below(length - start);
            let media = 512 + (start * 15360 / 48000) as i32;
            track.edits.push(((end - start) as u32, media, NORMAL));
        }
        let input = TestFile::new(&progressive(&[track]));
        let (_, output) = succeed(&input, &["--size", "16x", "--qp", "20"]);
        check_pictures(&input, &output, (16, 10));
    }
}

/// Offsets are counted in units of the timescale, and have 32 bits.
#[test]
fn a_fine_timescale_leaves_room_for_the_offsets() {
    for duration in [40_000_000, 130_000_000, 900_000_000, 4_000_000_000] {
        let mut track = TestTrack { timescale: 1_000_000_000, edits: Vec::new(), ..grey_track((32, 18), 40, Stream::default()) };
        for sample in &mut track.samples {
            (sample.duration, sample.shift) = (duration, 0);
        }
        let input = TestFile::new(&progressive(&[track]));
        let (report, output) = succeed(&input, &["--size", "16x"]);
        assert!(report.contains("\"pictures\":40,"), "{report}");
        check_pictures(&input, &output, (16, 10));
    }
}

/// QuickTime defines version 0 of the box with the offsets only.
#[test]
fn the_offsets_are_written_in_the_version_that_every_reader_knows() {
    let mut file = progressive(&[grey_track((32, 18), 24, Stream::default())]);
    for brand in [b"isom", b"qt  "] {
        file[8..12].copy_from_slice(brand);
        let input = TestFile::new(&file);
        let (_, output) = succeed(&input, &["--size", "16x"]);
        check_pictures(&input, &output, (16, 10));
        let content = output.read();
        let boxes: Vec<_> = content.windows(8).filter(|bytes| bytes.starts_with(b"ctts")).map(|bytes| bytes[4]).collect();
        assert_eq!(boxes, [0], "{brand:?}");
    }
}

/// Two parts that follow each other without a pause, but lie in the other order in the
/// media, and far apart.
#[test]
fn parts_that_change_places_are_decoded_one_after_the_other() {
    let mut track = grey_track((32, 18), 120, Stream::default());
    let part = |first: i32| (40 * 1600, 512 + 512 * first, NORMAL);
    track.edits = vec![part(75), part(5), part(60)];
    let input = TestFile::new(&progressive(&[track]));
    let (report, output) = succeed(&input, &["--size", "16x"]);
    assert!(report.contains("\"pictures\":120,"), "{report}");
    check_pictures(&input, &output, (16, 10));
}

/// Some programs do not know how long the last picture lasts, and state 0.
#[test]
fn a_last_picture_without_a_duration_is_kept() {
    for (count, edits) in [(1, &[][..]), (3, &[]), (3, &[(3200, 0, NORMAL)]), (3, &[(1000, -1, NORMAL), (3200, 0, NORMAL)])] {
        let mut track = grey_track(SIZE, count, Stream::default());
        track.samples.iter_mut().for_each(|sample| sample.shift = 0);
        track.samples[count - 1].duration = 0;
        track.edits = edits.to_vec();
        let input = TestFile::new(&progressive(&[track]));
        let (report, output) = succeed(&input, &["--size", "128x"]);
        assert!(report.contains(&format!("\"pictures\":{count},")), "{report}");
        check_pictures(&input, &output, (128, 72));
        // Not every player shows a picture for which no time is left.
        let last = shown(&Movie::open(output.path()).unwrap(), 0).pop().unwrap();
        assert!(last.2 > last.1, "{last:?}");
    }
}

#[test]
fn pictures_that_have_the_size_already_are_copied() {
    let input = TestFile::new(&progressive(&[grey_track(SIZE, 8, Stream::default()), sound(5)]));
    let (report, output) = succeed(&input, &["--size", "64x36"]);
    assert!(report.contains("\"pictures\":{ \"track\":1, \"action\":\"copied\", \"reason\":\"the pictures are as requested"), "{report}");
    let [was, is] = [&input, &output].map(|file| Movie::open(file.path()).unwrap());
    assert_eq!(samples(&was, 0), samples(&is, 0));
}

/// Two samples of 4:3 next to each other are as wide as three square ones are high.
#[test]
fn the_shape_of_the_pictures_stays() {
    let wide = |stream| grey_track((48, 36), 8, stream);
    let by_box = with_box(wide(Stream::default()), b"pasp", &words(&[4, 3]));
    let by_stream = wide(Stream { sample_aspect: Some((4, 3)), ..Default::default() });
    for track in [by_box, by_stream] {
        let input = TestFile::new(&progressive(&[track]));
        // With square samples, the same height takes more width.
        let (report, output) = succeed(&input, &["--size", "x36"]);
        assert!(report.contains("\"input_size\":\"48x36\", \"size\":\"64x36\""), "{report}");
        check_pictures(&input, &output, (64, 36));
        assert!(!has(&output, b"pasp"));
        assert_eq!(decoded(&Movie::open(output.path()).unwrap(), 0)[0].sample_aspect, Some((1, 1)));
        // Without a new size, the samples keep their shape.
        let (_, output) = succeed(&input, &["--qp", "20"]);
        check_pictures(&input, &output, (48, 36));
        let stated = decoded(&Movie::open(output.path()).unwrap(), 0)[0].sample_aspect;
        assert!(has(&output, b"pasp") == has(&input, b"pasp") && stated.is_some() == !has(&input, b"pasp"));

        let error = fail(&input, &["--size", "48x36"], "invalid_request", "--size: 48x36 would distort the pictures");
        assert!(error.contains("48x28 and 64x36 keep the shape"), "{error}");
    }

    // The header of the track says 16:9 like the box, 4:3, or only repeats the size.
    let mut file = progressive(&[with_box(wide(Stream::default()), b"pasp", &words(&[4, 3]))]);
    let header = inside(&file, b"tkhd") + 76;
    put(&mut file, header, 240 << 16);
    let about = "the width is 1.3333 times the height by the track header, but 1.7778 times by the pictures";
    fail(&TestFile::new(&file), &["--size", "x36"], "unsupported_format", about);
    succeed(&TestFile::new(&file), &["--qp", "20"]);
    put(&mut file, header, 48 << 16);
    put(&mut file, header + 4, 36 << 16);
    let (_, output) = succeed(&TestFile::new(&file), &["--size", "x72"]);
    assert_eq!(Movie::open(output.path()).unwrap().display(0).unwrap().1, 128.0);
    // Where the pictures say nothing, the header decides.
    let mut file = progressive(&[wide(Stream::default())]);
    let (_, output) = succeed(&TestFile::new(&file), &["--size", "x72"]);
    assert_eq!(Movie::open(output.path()).unwrap().display(0).unwrap().1, 128.0);

    // If its matrix makes the pictures wider, they have this width themselves now.
    let shown = |file: &[u8], matrix: [u32; 9], size: [u32; 2], request: &str| {
        let mut file = file.to_vec();
        for (i, value) in matrix.into_iter().chain(size).enumerate() {
            put(&mut file, header - 36 + 4 * i, value);
        }
        let input = TestFile::new(&file);
        let (_, output) = succeed(&input, &["--size", request]);
        let movie = Movie::open(output.path()).unwrap();
        (decoded(&movie, 0)[0].width, movie.display(0).unwrap())
    };
    let (wider, one, small) = (NORMAL * 4 / 3, 1 << 30, [48 << 16, 36 << 16]);
    let upright = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
    assert_eq!(shown(&file, [wider, 0, 0, 0, NORMAL, 0, 0, 0, one], small, "x72"), (128, (upright, 128.0, 72.0)));
    let turned = [0, wider, 0, NORMAL.wrapping_neg(), 0, 0, 36 << 16, 0, one];
    let on_its_side = [0.0, 1.0, 0.0, -1.0, 0.0, 0.0, 72.0, 0.0, 1.0];
    assert_eq!(shown(&file, turned, small, "72x"), (128, (on_its_side, 128.0, 72.0)));
    // A header without a size can turn them as well.
    let turned = [0, NORMAL, 0, NORMAL.wrapping_neg(), 0, 0, 36 << 16, 0, one];
    assert_eq!(shown(&file, turned, [0, 0], "72x96"), (96, (on_its_side, 96.0, 72.0)));
    // A matrix that shows nothing is taken for none.
    assert_eq!(shown(&file, [0, 0, 0, 0, 0, 0, 0, 0, one], small, "96x72").0, 96);
    // The box and the matrix can make them wider, but a contradiction is refused.
    file = progressive(&[with_box(wide(Stream::default()), b"pasp", &words(&[4, 3]))]);
    let header = inside(&file, b"tkhd") + 76;
    put(&mut file, header, 48 << 16);
    put(&mut file, header + 4, 36 << 16);
    put(&mut file, header - 36, NORMAL * 2);
    fail(&TestFile::new(&file), &["--size", "x72"], "unsupported_format", "the width is 2.6667 times the height by the track header");
}

/// The picture of a phone lies on its side in the file. What lies on it moves with it.
#[test]
fn everything_on_the_picture_keeps_its_place() {
    let tracks = [grey_track(SIZE, 20, Stream::default()), subtitles(&[200, 100])];
    let mut file = progressive(&tracks);
    let headers = file.windows(4).enumerate().filter(|bytes| bytes.1 == b"tkhd").map(|bytes| bytes.0 + 4 + 40);
    let [matrix, second] = headers.collect::<Vec<_>>().try_into().unwrap();
    for (i, value) in [0, NORMAL, 0, NORMAL.wrapping_neg(), 0, 0, 180 << 16, 0, 1 << 30].into_iter().enumerate() {
        put(&mut file, matrix + 4 * i, value);
    }
    // The subtitles lie at the bottom.
    for (at, value) in [(24, 10 << 16), (28, 240 << 16), (36, 160 << 16), (40, 60 << 16)] {
        put(&mut file, second + at, value);
    }
    let input = TestFile::new(&file);
    let (report, output) = succeed(&input, &["--size", "72x128"]);
    assert!(report.contains("\"input_size\":\"36x64\", \"size\":\"72x128\""), "{report}");
    check_pictures(&input, &output, (128, 72));
    let movie = Movie::open(output.path()).unwrap();
    assert_eq!(movie.display(0).unwrap(), ([0.0, 1.0, 0.0, -1.0, 0.0, 0.0, 72.0, 0.0, 1.0], 128.0, 72.0));
    let ([a, b, _, c, d, _, x, y, _], width, height) = movie.display(1).unwrap();
    assert!((a - 0.4).abs() < 1e-4 && (d - 0.4).abs() < 1e-4 && (b, c, x, y) == (0.0, 0.0, 4.0, 96.0));
    assert_eq!((width, height), (160.0, 60.0));

    // Nothing is too small to have a place.
    let mut thin = file.clone();
    put(&mut thin, second + 40, 1 << 16);
    let (_, output) = succeed(&TestFile::new(&thin), &["--size", "72x"]);
    let ([_, _, _, _, d, ..], _, height) = Movie::open(output.path()).unwrap().display(1).unwrap();
    assert!((d * height - 0.4).abs() < 0.001);

    // New subtitles get their place in the new size.
    let (_, output) = succeed(&input, &["--size", "180x320", "--subtitles", text_file(TWO_LINES).path()]);
    let movie = Movie::open(output.path()).unwrap();
    let ([a, .., x, y, _], width, height) = movie.display(2).unwrap();
    assert_eq!((a, x, y, width, height), (1.0, 0.0, 272.0, 180.0, 48.0));

    // The matrix of the movie applies to everything. What it does stays the same.
    let movie = inside(&file, b"mvhd") + 36;
    let mut moved = file.clone();
    for (i, value) in [NORMAL / 2, 0, 0, 0, NORMAL / 2, 0, 10 << 16, 20 << 16, 1 << 30].into_iter().enumerate() {
        put(&mut moved, movie + 4 * i, value);
    }
    let input = TestFile::new(&moved);
    let (_, output) = succeed(&input, &["--size", "90x160"]);
    let areas = [&input, &output].map(|file| {
        let movie = Movie::open(file.path()).unwrap();
        [0, 1].map(|track| {
            let ([a, b, _, c, d, _, x, y, _], width, height) = movie.display(track).unwrap();
            [x.min(x + a * width + c * height), y.min(y + b * width + d * height), (a * width + c * height).abs(), (b * width + d * height).abs()]
        })
    });
    for (was, is) in areas[0].iter().flatten().zip(areas[1].iter().flatten()) {
        assert!((was / 2.0 - is).abs() < 0.01, "{areas:?}");
    }

    // Another angle than a right one has no size of its own.
    for (i, value) in [NORMAL, NORMAL / 2, 0, (NORMAL / 2).wrapping_neg(), NORMAL].into_iter().enumerate() {
        put(&mut file, matrix + 4 * i, value);
    }
    fail(&TestFile::new(&file), &["--size", "72x"], "unsupported_format", "by another angle");
}

/// A player that is not told what the colours are guesses it from the size.
#[test]
fn the_colours_keep_their_meaning() {
    let known = ColorInfo {
        colour_primaries: Some(9),
        transfer_characteristics: Some(16),
        matrix_coefficients: Some(9),
        full_range: true,
        chroma_location: Some(2),
    };
    let nclx = [&b"nclx"[..], &[0, 9, 0, 16, 0, 9, 0x80]].concat();
    let color_of = |file: &TestFile| decoded(&Movie::open(file.path()).unwrap(), 0)[0].color;
    let stream = Stream { color: known, ..Default::default() };
    let input = TestFile::new(&progressive(&[with_box(grey_track(SIZE, 4, stream), b"colr", &nclx)]));
    let (_, output) = succeed(&input, &["--size", "128x"]);
    assert!(color_of(&output) == known && has(&output, &[&b"colr"[..], &nclx].concat()));

    // Some guess by the height alone, so small pictures are enough here.
    let (tall, short) = ((160, 580), (16, 58));
    for (from, to, stated) in [(tall, "16x58", Some(1)), (short, "160x580", Some(6)), (short, "32x116", None)] {
        let changed = |matrix_coefficients, boxes: &[u8]| {
            let color = ColorInfo { matrix_coefficients, ..Default::default() };
            let mut track = grey_track(from, 1, Stream { color, ..Default::default() });
            if !boxes.is_empty() {
                track = with_box(track, b"colr", boxes);
            }
            let mut file = progressive(&[track]);
            let header = inside(&file, b"tkhd") + 76;
            put(&mut file, header, from.0 << 16);
            put(&mut file, header + 4, from.1 << 16);
            color_of(&succeed(&TestFile::new(&file), &["--size", to]).1).matrix_coefficients
        };
        // There is no guess if the stream or the file states it.
        assert_eq!((changed(None, b""), changed(Some(5), b""), changed(None, &nclx)), (stated, Some(5), None), "{to}");
    }
}

/// What describes the old pictures does not describe the new ones.
#[test]
fn what_no_longer_holds_is_left_out_and_named() {
    let clap = |width: u32, height: u32| words(&[width, 1, height, 1, 0, 1, 0, 1]);
    let track = with_box(grey_track(SIZE, 4, Stream::default()), b"btrt", &words(&[1, 2, 3]));
    let track = with_box(with_box(track, b"clap", &clap(64, 36)), b"clli", &[0, 9, 0, 8]);
    let mut file = progressive(&[track]);
    insert(&mut file, &[b"moov", b"trak"], &boxed(b"tapt", &full(b"clef", 0, 0, &words(&[320 << 16, 180 << 16]))));
    let input = TestFile::new(&file);
    let left_out = |report: &str| {
        let list = report.split_once("\"not_carried_over\":").unwrap().1.split_once("\n  ]").unwrap().0;
        let names = list.split('"').filter(|name| name.starts_with("moov")).map(|path| path.rsplit('/').next().unwrap().to_string());
        names.collect::<Vec<_>>()
    };
    let (report, output) = succeed(&input, &["--size", "128x"]);
    assert_eq!(left_out(&report), ["btrt", "clap", "tapt"], "{report}");
    assert!(has(&output, b"clli") && !has(&output, b"clap") && !has(&output, b"tapt"));
    let (report, output) = succeed(&input, &["--qp", "20"]);
    assert_eq!(left_out(&report), ["btrt"], "{report}");
    assert!(has(&output, b"clli") && has(&output, b"clap") && has(&output, b"tapt"));

    let cut_off = with_box(grey_track(SIZE, 4, Stream::default()), b"clap", &clap(60, 36));
    let input = TestFile::new(&progressive(&[cut_off]));
    fail(&input, &["--size", "128x"], "unsupported_format", "only a part of the pictures");
    succeed(&input, &["--qp", "20"]);
}

#[test]
fn volume_subtitles_and_size_change_together() {
    let sound = aac_track(&tone(48_000, |_| -30.0), 0);
    let input = TestFile::new(&progressive(&[grey_track(SIZE, 30, Stream::default()), sound]));
    let text = text_file(TWO_LINES);
    let (report, output) = succeed(&input, &["--gain", "6", "--size", "128x", "--subtitles", text.path()]);
    assert!(report.contains("\"gain_db\":6.00") && report.contains("\"size\":\"128x72\""), "{report}");
    let actions = report.split("\"action\":").skip(3).map(|rest| rest.split('"').nth(1).unwrap()).collect::<Vec<_>>();
    assert_eq!(actions, ["encoded", "encoded", "added"]);
    check_pictures(&input, &output, (128, 72));
    assert_eq!(lines(&Movie::open(output.path()).unwrap(), 2).len(), 2);
}

#[test]
fn pictures_that_cannot_be_changed_are_refused_before_the_work() {
    let input = TestFile::new(&progressive(&[grey_track(SIZE, 4, Stream::default())]));
    fail(&input, &["--size", "65x36"], "invalid_request", "must be even and greater than 0, not 65x36");
    fail(&input, &["--size", "0x"], "invalid_request", "greater than 0");
    fail(&input, &["--size", "100000x"], "dimensions_exceeded", "");
    fail(&input, &["--qp", "52"], "invalid_range", "--qp");
    fail(&TestFile::new(&progressive(&[sound(4)])), &["--qp", "20"], "no_video_track", "");
    fail(&TestFile::new(&progressive(&[TestTrack { entries: vec![mp4a(1)], ..video(4) }])), &["--qp", "20"], "unsupported_codec", "");

    // Another size, or other colours, from the fifth picture on.
    let track = grey_track(SIZE, 8, Stream::default());
    let changed = |other: TestTrack| {
        let units = [&track.units[..4], &other.units[4..]].concat();
        let samples = track.samples.iter().zip(&units).map(|(sample, unit)| Stated { size: unit.len() as u32, ..*sample }).collect();
        let entries = [&track.entries[..], &other.entries].concat();
        TestFile::new(&progressive(&[TestTrack { entries, second_from: 4, units, samples, ..track.clone() }]))
    };
    fail(&changed(grey_track((32, 18), 8, Stream::default())), &["--qp", "20"], "unsupported_format", "change within the track");
    let color = ColorInfo { full_range: true, ..Default::default() };
    fail(&changed(grey_track(SIZE, 8, Stream { color, ..Default::default() })), &["--qp", "20"], "unsupported_format", "change within the track");
    let shaped = with_box(track.clone(), b"pasp", &words(&[4, 3]));
    fail(&changed(shaped.clone()), &["--size", "128x"], "unsupported_format", "the shape of the samples changes");
    fail(&changed(shaped), &["--qp", "20"], "unsupported_format", "changes within the track");
    // The same twice is no change.
    let input = changed(track.clone());
    check_pictures(&input, &succeed(&input, &["--size", "32x"]).1, (32, 18));
}

/// The means of the luma samples of four parts of a picture: above on the left and on the
/// right, and below.
fn quarters(frame: &DecodedFrame) -> [u8; 4] {
    let (width, height) = (frame.width as usize, frame.height as usize);
    [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(x, y)| {
        let rows = frame.planes[0].data.chunks_exact(width).skip(y * height / 2 + 4).take(height / 2 - 8);
        let samples: Vec<u32> = rows.flat_map(|row| &row[x * width / 2 + 4..][..width / 2 - 8]).map(|&sample| sample as u32).collect();
        (samples.iter().sum::<u32>() as f64 / samples.len() as f64).round() as u8
    })
}

/// A picture with another grey in each quarter: 50 and 90 above, 130 and 170 below.
fn four_greys(count: usize, (width, height): (u32, u32)) -> TestTrack {
    let wish = Wish { width, height, rate: (30, 1), is_rate_constant: true, qp: 10, key_interval: 30, color: ColorInfo::default(), sample_aspect: None };
    let settings = Choices::new(wish).unwrap();
    let mut encoder = Pictures::new(&settings, 0).unwrap();
    let at = |index: u32| 50 + 40 * (index % width * 2 / width) as u8 + 80 * (index / width * 2 / height) as u8;
    let luma: Vec<u8> = (0..width * height).map(at).collect();
    let chroma = vec![128; luma.len() / 4];
    let mut units: Vec<Vec<u8>> = Vec::new();
    let push = |push: &mut dyn FnMut(NewPicture) -> omva::R<()>| {
        (0..count).try_for_each(|_| push(NewPicture { planes: [luma.clone(), chroma.clone(), chroma.clone()], duration: 1, is_apart: true }))
    };
    let end = encoder.side_by_side(|to| push(&mut |picture| to(picture, ())), |encoded, ()| Ok(encoded.data), |data| {
        units.push(data);
        Ok(())
    });
    end.unwrap();
    let samples = video(count).samples.into_iter().zip(&units).map(|(sample, unit)| Stated { size: unit.len() as u32, shift: 0, ..sample });
    let config = settings.config();
    TestTrack { entries: vec![entry(&config.sps[0], &config.pps[0], (width, height))], samples: samples.collect(), units, ..video(count) }
}

/// A file whose first track is shown in this size.
fn with_size(mut file: Vec<u8>, (width, height): (u32, u32)) -> TestFile {
    let header = file.windows(4).position(|bytes| bytes == b"tkhd").unwrap() + 4 + 76;
    put(&mut file, header, width << 16);
    put(&mut file, header + 4, height << 16);
    TestFile::new(&file)
}

/// The picture as a player shows it: turned as the header says.
fn as_shown(movie: &Movie) -> ((u32, u32), [u8; 4]) {
    let (frame, (matrix, ..)) = (&decoded(movie, 0)[0], movie.display(0).unwrap());
    let [a, b, _, c, d, ..] = matrix;
    let stored = quarters(frame);
    let is_turned = a == 0.0 && d == 0.0;
    // The quarter of the stored picture that is seen at the place (x, y).
    let seen = [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(x, y): (usize, usize)| {
        let (p, q) = if is_turned { (if b < 0.0 { 1 - y } else { y }, if c < 0.0 { 1 - x } else { x }) } else { (if a < 0.0 { 1 - x } else { x }, if d < 0.0 { 1 - y } else { y }) };
        stored[2 * q + p]
    });
    (if is_turned { (frame.height, frame.width) } else { (frame.width, frame.height) }, seen)
}

#[test]
fn pictures_are_turned_by_the_file_or_themselves() {
    let input = with_size(progressive(&[four_greys(4, (96, 64)), sound(5)]), (96, 64));
    let turns: [(&[&str], [u8; 4], &str); 7] = [
        (&["--turn", "90"], [130, 50, 170, 90], "turned by 90"),
        (&["--turn", "180"], [170, 130, 90, 50], "turned by 180"),
        (&["--turn", "270"], [90, 170, 50, 130], "turned by 270"),
        (&["--mirror"], [90, 50, 170, 130], "mirrored"),
        (&["--turn", "90", "--mirror"], [50, 130, 90, 170], "turned by 90 and mirrored"),
        (&["--turn", "180", "--mirror"], [130, 170, 50, 90], "turned by 180 and mirrored"),
        (&["--turn", "270", "--mirror"], [170, 90, 130, 50], "turned by 270 and mirrored"),
    ];
    for (request, expected, words) in turns {
        let size = if request.contains(&"90") || request.contains(&"270") { (64, 96) } else { (96, 64) };
        let (report, output) = succeed(&input, request);
        let movie = Movie::open(output.path()).unwrap();
        assert!(report.contains("\"action\":\"turned\"") && report.contains(&format!("\"orientation\":\"{words}\"")), "{report}");
        // Nothing was encoded, and the whole picture lies where it did.
        assert_eq!(samples(&movie, 0), samples(&Movie::open(input.path()).unwrap(), 0));
        assert_eq!(as_shown(&movie), (size, expected), "{request:?}");
        let area = omva::mux::compose::area_of(&movie, 0).unwrap();
        assert_eq!((area.x, area.y, area.width, area.height), (0.0, 0.0, size.0 as f64, size.1 as f64));

        let is_near = |seen: [u8; 4], wanted: [u8; 4]| seen.iter().zip(wanted).all(|(a, b)| a.abs_diff(b) <= 1);
        let (report, upright) = succeed(&input, &[request, &["--upright"]].concat());
        let movie = Movie::open(upright.path()).unwrap();
        assert!(report.contains("\"orientation\":\"upright\""), "{report}");
        assert_eq!((movie.display(0).unwrap().0[0], as_shown(&movie).0), (1.0, size));
        assert!(is_near(as_shown(&movie).1, expected), "{request:?}: {:?}", as_shown(&movie));
        // What the file turns can be made upright later as well, and be cut.
        let (_, later) = succeed(&TestFile::new(&std::fs::read(output.path()).unwrap()), &["--upright"]);
        assert_eq!(decoded(&Movie::open(later.path()).unwrap(), 0)[0].planes[0].data, decoded(&movie, 0)[0].planes[0].data);
        for options in [&["--upright"][..], &[]] {
            let crop = format!("{}x{}+0+{}", size.0, size.1 / 2, size.1 / 2);
            let (_, part) = succeed(&TestFile::new(&std::fs::read(output.path()).unwrap()), &[&["--crop", &crop], options].concat());
            let movie = Movie::open(part.path()).unwrap();
            let (left, right) = (expected[2], expected[3]);
            assert_eq!(as_shown(&movie).0, (size.0, size.1 / 2));
            assert!(is_near(as_shown(&movie).1, [left, right, left, right]), "{request:?} {options:?}: {:?}", as_shown(&movie));
        }
    }
    let (report, _) = succeed(&input, &["--upright"]);
    assert!(report.contains("\"action\":\"copied\""), "{report}");
}

#[test]
fn pictures_fit_into_a_size_or_fill_it() {
    let input = with_size(progressive(&[four_greys(4, (96, 64))]), (96, 64));
    let first = |request: &[&str]| {
        let (report, output) = succeed(&input, request);
        (report, decoded(&Movie::open(output.path()).unwrap(), 0).remove(0))
    };
    let (report, frame) = first(&["--fit", "96x120"]);
    assert!(report.contains("\"used_part\":\"96x64+0+0\", \"filled_part\":\"96x64+0+28\""), "{report}");
    let line = |y: usize| &frame.planes[0].data[96 * y..][..96];
    assert!([0, 20, 100, 119].iter().all(|&y| line(y).iter().all(|sample| sample.abs_diff(16) <= 1)));
    assert!(line(40)[..40].iter().all(|sample| sample.abs_diff(50) <= 2) && line(80)[60..].iter().all(|sample| sample.abs_diff(170) <= 2));

    let (report, frame) = first(&["--fill", "48x96"]);
    assert!(report.contains("\"used_part\":\"32x64+32+0\", \"filled_part\":\"48x96+0+0\""), "{report}");
    assert!(quarters(&frame).iter().zip([50, 90, 130, 170]).all(|(a, b)| a.abs_diff(b) <= 2));

    let (report, frame) = first(&["--crop", "48x32+48+32", "--size", "96x"]);
    assert!(report.contains("\"size\":\"96x64\"") && quarters(&frame).iter().all(|grey| grey.abs_diff(170) <= 1), "{report}");

    for (request, message) in [
        (["--crop", "50x31+0+0"], "--crop: the width and the height must be even"),
        (["--crop", "48x32+1+0"], "--crop: the place must be even, not 1 and 0"),
        (["--crop", "96x64+2+0"], "--crop: the part goes beyond the pictures, which are shown with 96x64"),
        (["--crop", "4294967294x64+4294967294+0"], "--crop: the part goes beyond"),
        (["--fit", "0x10"], "--fit: the width and the height must be even and greater than 0"),
        (["--fill", "9x10"], "--fill: the width and the height must be even"),
    ] {
        fail(&input, &request, "invalid_request", message);
    }
}

/// Which pictures of `input` the movie `output` shows, and when, in milliseconds.
fn shown_of(input: &TestFile, output: &TestFile) -> (Vec<usize>, Vec<(i64, i64)>) {
    let [input, output] = [input, output].map(|file| seen(&Movie::open(file.path()).unwrap(), 0));
    let known: Vec<f64> = input.iter().map(|(_, frame)| mean(frame, 0)).collect();
    let milliseconds = |seconds: f64| (1000.0 * seconds).round() as i64;
    let number = |frame: &DecodedFrame| {
        let distance = |index: &usize| (1000.0 * (known[*index] - mean(frame, 0)).abs()) as u64;
        (0..known.len()).min_by_key(distance).unwrap()
    };
    output.iter().map(|((_, start, end), frame)| (number(frame), (milliseconds(*start), milliseconds(*end)))).unzip()
}

#[test]
fn another_rate_shows_what_the_movie_shows_at_each_time() {
    // 15 pictures, 30 in a second.
    let input = TestFile::new(&progressive(&[grey_track(SIZE, 15, Stream::default()), sound(20)]));
    let (report, output) = succeed(&input, &["--rate", "15"]);
    assert!(report.contains("\"pictures\":8,") && report.contains("\"repeated\":0, \"dropped\":7"), "{report}");
    let (seen, times) = shown_of(&input, &output);
    assert_eq!(seen, [0, 2, 4, 6, 8, 10, 12, 14]);
    // The last one ends when the movie did.
    assert_eq!((times[1].0, times[7]), (67, (467, 500)));

    let (report, output) = succeed(&input, &["--rate", "59.94"]);
    assert!(report.contains("\"rate\":\"60000/1001\", \"repeated\":15, \"dropped\":0"), "{report}");
    let (seen, times) = shown_of(&input, &output);
    assert_eq!(seen, (0..30).map(|k| k / 2).collect::<Vec<_>>());
    assert_eq!((times[0].0, times[29].1), (0, 500));

    let (_, output) = succeed(&input, &["--rate", "24"]);
    assert_eq!(shown_of(&input, &output).0, [0, 1, 2, 3, 5, 6, 7, 8, 10, 11, 12, 13]);

    for rate in ["60/2", "30.0"] {
        let (report, _) = succeed(&input, &["--rate", rate]);
        assert!(report.contains("\"action\":\"copied\""), "{report}");
    }
    // The last picture can be held for long, as at the end of a recorded screen.
    let mut held = grey_track(SIZE, 15, Stream::default());
    held.samples.last_mut().unwrap().duration *= 90;
    held.edits = vec![(2 * 48_000, held.edits.first().map_or(0, |edit| edit.1), NORMAL)];
    let input = TestFile::new(&progressive(&[held]));
    let (report, output) = succeed(&input, &["--rate", "30"]);
    assert!(report.contains("\"action\":\"encoded\""), "{report}");
    let times = shown_of(&input, &output).1;
    assert!(times.len() == 60 && times.iter().all(|(start, end)| end - start <= 50), "{times:?}");

    // A pause stays as long as it is, and so does what is shown around it.
    let paused = |edits: &[(u32, i32, u32)]| {
        let track = TestTrack { edits: edits.to_vec(), ..grey_track(SIZE, 16, Stream::default()) };
        TestFile::new(&progressive(&[track]))
    };
    let second = 48_000;
    let input = paused(&[(second / 5, -1, NORMAL), (second / 3, 0, NORMAL), (second / 10, -1, NORMAL), (second / 5, 5120, NORMAL)]);
    let before = shown_of(&input, &input).1;
    for rate in ["15", "24", "50", "60"] {
        let (_, output) = succeed(&input, &["--rate", rate]);
        let (_, times) = shown_of(&input, &output);
        let pauses = |times: &[(i64, i64)]| times.windows(2).filter(|pair| pair[1].0 - pair[0].1 > 1).map(|pair| (pair[0].1, pair[1].0)).collect::<Vec<_>>();
        assert_eq!(pauses(&before).len(), 1);
        assert_eq!(pauses(&times), pauses(&before), "{rate}");
        assert_eq!((times[0].0, times.last().unwrap().1), (before[0].0, before.last().unwrap().1), "{rate}");
    }
    for rate in ["0", "30/0", "1001", "1000001/2000", "1/1001"] {
        fail(&input, &["--rate", rate], "invalid_range", "--rate must be between");
    }
}

#[test]
fn what_lies_on_the_pictures_follows_them_into_another_shape() {
    let tracks = [grey_track(SIZE, 4, Stream::default()), subtitles(&[200, 100])];
    let input = TestFile::new(&progressive(&tracks));
    let old = Movie::open(input.path()).unwrap();
    let area = |movie: &Movie, track: usize| omva::mux::compose::area_of(movie, track).unwrap();
    let (whole, text) = (area(&old, 0), area(&old, 1));
    for request in [&["--turn", "90"][..], &["--crop", "20x36+10+0"], &["--fit", "64x200"]] {
        let (_, output) = succeed(&input, request);
        let movie = Movie::open(output.path()).unwrap();
        let (new_whole, new_text) = (area(&movie, 0), area(&movie, 1));
        let (across, down) = (new_whole.width / whole.width, new_whole.height / whole.height);
        assert!((across / down - 1.0).abs() > 0.1, "{request:?}");
        let expected = omva::mux::compose::Area { x: text.x * across, y: text.y * down, width: text.width * across, height: text.height * down };
        assert!(omva::mux::compose::is_same_area(new_text, expected), "{request:?}: {new_text:?} instead of {expected:?}");
        // The letters keep their shape.
        let ([a, b, _, c, d, ..], ..) = movie.display(1).unwrap();
        assert!(a > 0.0 && (a - d).abs() < 1e-4 && b == 0.0 && c == 0.0, "{request:?}: {a} {d}");
    }
}

#[test]
fn what_would_be_wrong_after_a_turn_is_refused() {
    // Another picture would stay as it is.
    let input = TestFile::new(&progressive(&[grey_track(SIZE, 4, Stream::default()), grey_track(SIZE, 4, Stream::default())]));
    for request in [&["--turn", "180"][..], &["--mirror"], &["--crop", "32x18+0+0"], &["--turn", "90", "--upright"]] {
        fail(&input, request, "unsupported_format", "a second track with pictures");
    }
    succeed(&input, &["--size", "128x"]);

    // Half of a right angle.
    let mut file = progressive(&[grey_track(SIZE, 4, Stream::default())]);
    let matrix = inside(&file, b"tkhd") + 40;
    let part = NORMAL / 10 * 7;
    for (at, value) in [(0, part), (4, part), (12, part.wrapping_neg()), (16, part)] {
        put(&mut file, matrix + at, value);
    }
    for request in [&["--upright"][..], &["--turn", "90"], &["--crop", "32x18+0+0"]] {
        fail(&TestFile::new(&file), request, "unsupported_format", "another angle than 90, 180 or 270 degrees");
    }
}

#[test]
fn a_part_of_a_stereo_picture_is_no_stereo_picture() {
    let input = TestFile::new(&progressive(&[with_box(grey_track(SIZE, 4, Stream::default()), b"st3d", &[0, 0, 0, 0, 2])]));
    for (request, is_kept) in [(&["--size", "128x"][..], true), (&["--turn", "180"], true), (&["--crop", "32x36+0+0"], false), (&["--mirror", "--upright"], false)] {
        let (report, output) = succeed(&input, request);
        assert_eq!(has(&output, b"st3d"), is_kept, "{request:?}");
        assert_eq!(report.contains("st3d"), !is_kept, "{report}");
    }
}
