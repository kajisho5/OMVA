//! Sound and pictures that get another codec.

use super::pictures::{grey_track, seen, shown, with_box, Stream};
use super::*;
use omva::h264::ColorInfo;
use omva::video::{self, Native};
use omva::picture;

/// The output under a name with this ending, which decides about the format.
fn into(ending: &str, input: &TestFile, arguments: &[&str]) -> Result<(String, TestFile), String> {
    let output = TestFile::ending_with(ending);
    let result = run(&[&[input.path()], arguments, &["--overwrite", "--output", output.path()]].concat());
    match result.status.code() {
        Some(0) => Ok((String::from_utf8(result.stdout).unwrap().replace(": ", ":"), output)),
        Some(1) => Err(String::from_utf8(result.stderr).unwrap()),
        code => panic!("{arguments:?}: {code:?}"),
    }
}

fn opened(file: &TestFile) -> Movie {
    Movie::open(file.path()).unwrap()
}

/// The brightness of the pictures of an H.264 track, as they follow each other.
fn greys(file: &TestFile) -> Vec<f64> {
    seen(&opened(file), 0).iter().map(|(_, picture)| picture.planes[0].data[700] as f64).collect()
}

fn native(movie: &Movie, track: usize) -> Vec<Native> {
    let own = &movie.tracks[track];
    let unit = |sample| picture::access_unit(movie, &sample);
    let config = picture::configuration(movie, own, 0).unwrap();
    own.samples.iter().map(|sample| video::decode_alone(&config, unit(sample).unwrap().data).unwrap()).collect()
}

/// Every codec for the sound plays the samples of the old one, at the same time.
#[test]
fn the_sound_can_have_another_codec() {
    let given = tone(30_000, |_| -6.0);
    let input = TestFile::new(&progressive(&[aac_track(&given, 480)]));
    let (old, before, _) = played(&input, 1);
    assert_eq!(old.codec, "aac");
    let cases = [
        ("aac", "mp4", 36.0), ("flac", "mp4", 88.0), ("mp2", "mp4", 40.0), ("ac3", "mov", 40.0), ("pcm_u8", "mov", 38.0),
        ("pcm_s16le", "mov", 88.0), ("pcm_s24be", "mp4", 130.0), ("pcm_f32le", "mp4", f64::INFINITY), ("pcm_f64be", "mov", f64::INFINITY),
        ("alaw", "mov", 34.0), ("mulaw", "mov", 34.0), ("adpcm_ima_qt", "mov", 30.0), ("adpcm_ms", "mov", 35.0),
    ];
    for (codec, ending, least) in cases {
        // The input has AAC already, so there has to be another reason to encode it.
        let extra: &[&str] = if codec == "aac" { &["--sound-bit-rate", "256000"] } else { &[] };
        let (report, output) = into(ending, &input, &[&["--sound-codec", codec], extra].concat()).unwrap();
        assert!(report.contains(&format!("\"codec\":\"{codec}\"")) && report.contains("\"action\":\"encoded\""), "{report}");
        let (sound, after, _) = played(&output, 1);
        assert_eq!((sound.codec, sound.start_time), (codec, old.start_time));
        assert_eq!(after.iter().map(Vec::len).collect::<Vec<_>>(), before.iter().map(Vec::len).collect::<Vec<_>>(), "{codec}");
        let sum = |of: &dyn Fn(f64, f64) -> f64| -> f64 {
            before.iter().zip(&after).flat_map(|(a, b)| a.iter().zip(b)).map(|(&a, &b)| of(a as f64, b as f64)).sum()
        };
        let ratio = 10.0 * omva::math::log10(sum(&|a, _| a * a) / sum(&|a, b| (a - b) * (a - b)));
        assert!(ratio >= least, "{codec}: {ratio} dB");
        // What exactly AAC sounds like depends on the decoder.
        assert!(report.contains("\"lossless\":false"), "{codec}: {report}");
    }
}

#[test]
fn the_same_codec_is_copied_and_sound_beyond_full_scale_is_counted() {
    let input = TestFile::new(&progressive(&[aac_track(&tone(20_000, |_| -6.0), 0)]));
    let (report, _) = into("mp4", &input, &["--sound-codec", "aac"]).unwrap();
    assert!(report.contains("\"action\":\"copied\"") && !report.contains("encoded"), "{report}");

    // A tone with 1 dB too much for a moment, as an encoder may return it.
    let input = TestFile::new(&progressive(&[aac_track(&tone(96_000, |i| if (30_000..30_500).contains(&i) { 1.0 } else { -6.0 }), 0)]));
    let before = played(&input, 1).1;
    let beyond = before.iter().flatten().filter(|&&value| (value as f64 * 32768.0).round() > 32767.0 || value as f64 * 32768.0 < -32768.5);
    let (report, _) = into("mov", &input, &["--sound-codec", "pcm_s16le"]).unwrap();
    assert_eq!(number(&report, "clipped_samples"), Some(beyond.count() as f64), "{report}");
    let (report, output) = into("mov", &input, &["--sound-codec", "pcm_f32le"]).unwrap();
    assert!(report.contains("\"clipped_samples\":null") || report.contains("\"clipped_samples\":0"), "{report}");
    assert!(played(&output, 1).1 == before);

    // So much is cut off here that it is another sound.
    let input = TestFile::new(&progressive(&[aac_track(&tone(20_000, |_| 3.0), 0)]));
    let error = into("mov", &input, &["--sound-codec", "pcm_s16le"]).map(|(report, _)| report).unwrap_err();
    assert!(error.contains("target_unreachable") && error.contains("beyond full scale") && error.contains("dB lower"), "{error}");
    into("mov", &input, &["--sound-codec", "pcm_s16le", "--gain", "-4"]).unwrap();
}

#[test]
fn a_codec_without_a_place_is_refused_with_the_endings_that_have_one() {
    let input = TestFile::new(&progressive(&[grey_track((64, 36), 4, Stream::default()), aac_track(&tone(20_000, |_| -6.0), 0)]));
    let cases = [
        ("mp4", &["--sound-codec", "pcm_u8"][..], "unsupported_codec", ".mov"),
        ("mkv", &["--sound-codec", "adpcm_ima_qt"], "unsupported_codec", ".mov"),
        // These formats have one order of bytes only.
        ("avi", &["--sound-codec", "pcm_s16be"], "unsupported_codec", ".mov"),
        ("mxf", &["--sound-codec", "pcm_s24be"], "unsupported_codec", ".mov"),
        ("aiff", &["--sound-codec", "pcm_s16le"], "unsupported_codec", ".caf"),
        ("mp4", &["--picture-codec", "ffv1"], "unsupported_codec", ".mkv"),
        ("mp4", &["--picture-codec", "v210"], "unsupported_codec", ".mov"),
        ("mov", &["--sound-codec", "opus"], "invalid_request", "flac"),
        ("mov", &["--picture-codec", "hevc"], "invalid_request", "mjpeg"),
        ("mov", &["--picture-codec", "png", "--qp", "20"], "invalid_request", "--qp"),
        ("mov", &["--picture-codec", "vp8", "--quality", "50"], "invalid_request", "--quality"),
        ("mov", &["--picture-codec", "vp8", "--qp", "128"], "invalid_range", "127"),
        ("mov", &["--picture-codec", "mjpeg", "--quality", "0"], "invalid_range", "100"),
        ("mov", &["--sound-codec", "flac", "--sound-bit-rate", "128000"], "invalid_request", "bit"),
        ("mov", &["--sound-codec", "ac3", "--sound-bit-rate", "100000"], "invalid_request", "96000"),
    ];
    for (ending, arguments, code, about) in cases {
        let error = into(ending, &input, arguments).map(|(report, _)| report).unwrap_err();
        assert!(error.contains(&format!("\"code\":\"{code}\"")) && error.contains(about), "{ending} {arguments:?}: {error}");
    }
}

/// Each picture is shown when it was, with its brightness, and the file says what it is.
#[test]
fn the_pictures_can_have_another_codec() {
    let color = ColorInfo { colour_primaries: Some(1), transfer_characteristics: Some(1), matrix_coefficients: Some(1), ..ColorInfo::default() };
    let input = TestFile::new(&progressive(&[grey_track((64, 36), 8, Stream { color, sample_aspect: Some((4, 3)) })]));
    let before = seen(&opened(&input), 0);
    // What the brightness 16 and 235 become, and the matrix that the file states.
    let cases = [
        ("vp8", "mov", (16.0, 235.0), 6), ("ffv1", "mov", (16.0, 235.0), 1), ("mjpeg", "mov", (0.0, 255.0), 6),
        ("rawvideo", "mov", (16.0, 235.0), 1), ("v210", "mov", (64.0, 940.0), 1), ("v308", "mov", (16.0, 235.0), 1),
        ("v408", "mov", (16.0, 235.0), 1), ("v410", "mov", (64.0, 940.0), 1),
    ];
    for (codec, ending, (black, white), matrix) in cases {
        let (report, output) = into(ending, &input, &["--picture-codec", codec]).unwrap();
        assert!(report.contains(&format!("\"codec\":\"{codec}\"")), "{report}");
        assert_eq!(number(&report, "key_frames"), Some(if codec == "vp8" { 1.0 } else { 8.0 }), "{report}");
        let movie = opened(&output);
        let track = &movie.tracks[0];
        let code = match codec {
            "ffv1" => b"FFV1",
            "mjpeg" => b"jpeg",
            "rawvideo" => b"2vuy",
            "vp8" => b"vp08",
            other => other.as_bytes().first_chunk().unwrap(),
        };
        assert_eq!(&track.entries[0].0, code);
        assert!(output.read().windows(4).any(|four| four == b"pasp"), "{codec}");
        let bytes = output.read();
        let stated = bytes.windows(15).find(|part| matches!(&part[..8], b"colrnclc" | b"colrnclx")).unwrap();
        let is_full = &stated[4..8] == b"nclx" && stated[14] == 128;
        assert_eq!((stated[13], is_full), (matrix, codec == "mjpeg"), "{codec}");
        let times: Vec<_> = shown(&movie, 0).into_iter().map(|(_, start, end)| (start, end)).collect();
        assert_eq!(times, before.iter().map(|((_, start, end), _)| (*start, *end)).collect::<Vec<_>>(), "{codec}");
        if matches!(codec, "vp8" | "mjpeg") {
            // Another matrix gives the same colour another brightness.
            continue;
        }
        for (new, (_, old)) in native(&movie, 0).iter().zip(&before) {
            let mean = |plane: &mut dyn Iterator<Item = f64>| {
                let (sum, count) = plane.fold((0.0, 0), |(sum, count), value| (sum + value, count + 1));
                sum / count as f64
            };
            let expected = black + (mean(&mut old.planes[0].data.iter().map(|&value| value as f64)) - 16.0) * (white - black) / 219.0;
            let found = mean(&mut new.planes[0].iter().map(|&value| value as f64));
            assert!((found - expected).abs() <= 2.0 * (white - black) / 219.0, "{codec}: {found} instead of {expected}");
        }
    }
}

/// A player can start every two seconds, and a file for QuickTime says that it is one.
#[test]
fn key_pictures_and_kind_of_file() {
    let input = TestFile::new(&progressive(&[grey_track((64, 36), 200, Stream::default())]));
    let (_, output) = into("mov", &input, &["--picture-codec", "vp8"]).unwrap();
    let movie = opened(&output);
    let keys: Vec<f64> = shown(&movie, 0).iter().zip(movie.tracks[0].samples.iter()).filter(|(_, sample)| sample.sync).map(|(shown, _)| shown.1).collect();
    assert!(keys.len() > 2 && keys.windows(2).all(|two| (two[1] - two[0] - 2.0).abs() < 0.05), "{keys:?}");
    assert_ne!(&output.read()[4..12], b"ftypqt  ");
    let (_, output) = into("mov", &input, &["--picture-codec", "v210"]).unwrap();
    assert_eq!(&output.read()[4..12], b"ftypqt  ");
}

/// What the report says about the pictures is true of all of them.
#[test]
fn nothing_gets_lost_without_a_word() {
    let input = TestFile::new(&progressive(&[grey_track((64, 36), 8, Stream::default())]));
    let (report, _) = into("mkv", &input, &["--picture-codec", "ffv1"]).unwrap();
    assert!(report.contains("\"lossless\":true"), "{report}");
    let (report, _) = into("mkv", &input, &["--picture-codec", "ffv1", "--rate", "10"]).unwrap();
    assert!(number(&report, "dropped").unwrap() > 0.0 && report.contains("\"lossless\":false"), "{report}");

    // A profile of the colours holds for the new pictures as well.
    let profile = [&b"prof"[..], &[7; 200]].concat();
    let input = TestFile::new(&progressive(&[with_box(grey_track((64, 36), 4, Stream::default()), b"colr", &profile)]));
    let (_, output) = into("mov", &input, &["--picture-codec", "v210"]).unwrap();
    assert!(output.read().windows(profile.len()).any(|part| part == profile));
}

#[test]
fn hap_is_not_encoded_twice() {
    let input = TestFile::new(&progressive(&[grey_track((64, 36), 4, Stream::default())]));
    for ending in ["mov", "mkv", "avi"] {
        let (_, hap) = into(ending, &input, &["--picture-codec", "hap"]).unwrap();
        let (report, _) = into("mkv", &hap, &["--picture-codec", "hap"]).unwrap();
        assert!(!report.contains("\"action\":\"encoded\""), "{ending}: {report}");
        let (report, _) = into("mkv", &hap, &["--picture-codec", "hap_q"]).unwrap();
        assert!(report.contains("\"action\":\"encoded\""), "{ending}: {report}");
    }
}

/// A file that became one of QuickTime has AAC in the structure that belongs there.
#[test]
fn sound_has_the_structure_of_the_file() {
    let input = TestFile::new(&progressive(&[grey_track((64, 36), 4, Stream::default()), aac_track(&tone(20_000, |_| -6.0), 0)]));
    for (codec, is_quicktime) in [("hap", true), ("vp8", false)] {
        let (_, output) = into("mov", &input, &["--picture-codec", codec, "--gain", "-3"]).unwrap();
        let bytes = output.read();
        assert_eq!(bytes.windows(8).any(|part| part == b"wave\0\0\0\x0c"), is_quicktime, "{codec}");
        assert_eq!(played(&output, 1).0.codec, "aac");
    }
}

/// A filter needs Y, Cb and Cr. A `colr` that speaks of R, G and B belongs to the old samples.
#[test]
fn other_changes_go_with_another_codec() {
    let input = TestFile::new(&progressive(&[grey_track((64, 36), 8, Stream::default())]));
    let shown_greys = greys(&input);
    for (arguments, size) in [(&["--size", "32x18"][..], (32, 18)), (&["--turn", "90", "--upright"], (36, 64)), (&["--filter", "brightness offset=0.1"], (64, 36))] {
        let (_, output) = into("mov", &input, &[&["--picture-codec", "ffv1"], arguments].concat()).unwrap();
        let pictures = native(&opened(&output), 0);
        assert_eq!((pictures.len(), (pictures[0].width, pictures[0].height)), (8, size), "{arguments:?}");
        let raised = if arguments[0] == "--filter" { 20.0..30.0 } else { -4.0..4.0 };
        // The colours of the darker ones do not exist in R, G and B, in which filters work.
        for (picture, &grey) in pictures.iter().zip(&shown_greys).filter(|(_, &grey)| grey >= 60.0) {
            let off = picture.planes[0][size.0 as usize * 9 + 9] as f64 - grey;
            assert!(raised.contains(&off), "{arguments:?}: {off}");
        }
    }
}

/// Programs state G, B and R in `colr` as well. The filters get what the samples are then.
#[test]
fn filters_work_on_pictures_whose_colr_says_rgb() {
    let color = ColorInfo { matrix_coefficients: Some(1), ..ColorInfo::default() };
    let track = grey_track((64, 36), 8, Stream { color, sample_aspect: None });
    let input = TestFile::new(&progressive(&[track]));
    let (_, rgb) = into("mov", &input, &["--picture-codec", "r210"]).unwrap();
    let pictures = native(&opened(&rgb), 0);
    assert!(pictures[0].color.matrix_coefficients == Some(0));
    let (report, output) = into("mov", &rgb, &["--filter", "brightness offset=0"]).unwrap();
    assert!(report.contains("\"chroma\":\"4:2:0\""), "{report}");
    let (old, new) = (greys(&input), greys(&output));
    assert!(old.len() == 8 && new.len() == 8 && old.iter().zip(&new).all(|(&a, b)| a < 60.0 || (a - b).abs() <= 2.0), "{old:?} became {new:?}");
}
