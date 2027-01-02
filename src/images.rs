//! Pictures that are coded one by one, as JPEG (ITU-T T.81) and PNG: those of a movie, and
//! files with a single one, which are read as a movie of one picture (movie model
//! specification, §3.6).

use crate::h264::{ColorInfo, Stated};
use crate::hevc::Frame;
use crate::input::{Input, Source};
use crate::movie::{Sample, Samples};
use crate::mux::foreign::{self, Facts, Foreign, ForeignTrack, Played};
use crate::mux::new_entries::{self, PictureFacts};
use crate::{jpeg, png, unsupported, PErr, R};

/// The codecs, with the colours that the file states around the pictures, and for JPEG the
/// number of rows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Coding {
    Jpeg(ColorInfo, u16),
    Png(ColorInfo),
}

/// The colours of the picture, and those of the file where it says nothing.
fn completed(picture: ColorInfo, file: &ColorInfo) -> ColorInfo {
    ColorInfo {
        colour_primaries: picture.colour_primaries.or(file.colour_primaries),
        transfer_characteristics: picture.transfer_characteristics.or(file.transfer_characteristics),
        ..picture
    }
}

/// ITU-T T.871: BT.601 with all values, and the samples of colour in the middle of those of
/// luma. Without the marker of T.871 that is usual as well, unless the movie states another
/// matrix.
fn jpeg_color(head: &jpeg::Head, file: &ColorInfo) -> ColorInfo {
    let stated = file.matrix_coefficients.filter(|&matrix| !head.is_jfif && matrix != 0);
    ColorInfo {
        colour_primaries: None,
        transfer_characteristics: None,
        matrix_coefficients: Some(if head.is_rgb { 0 } else { stated.unwrap_or(6) }),
        full_range: true,
        chroma_location: Some(1),
    }
}

fn png_color(head: &png::Head) -> ColorInfo {
    let (colour_primaries, transfer_characteristics) = head.color.unzip();
    ColorInfo { colour_primaries, transfer_characteristics, matrix_coefficients: Some(0), full_range: head.full_range, chroma_location: None }
}

impl Coding {
    /// What the picture `data` states.
    pub fn stated(&self, data: &[u8]) -> R<Stated> {
        let (width, height, color) = match self {
            Coding::Jpeg(file, _) => {
                let head = jpeg::Head::read(data)?;
                (head.width, head.height, completed(jpeg_color(&head, file), file))
            }
            Coding::Png(file) => {
                let head = png::Head::read(data)?;
                (head.width, head.height, completed(png_color(&head), file))
            }
        };
        Ok(Stated { width: width as u32, height: height as u32, color, sample_aspect: None })
    }

    /// The picture `data`, which has the number `number`.
    pub fn decode(&self, number: u32, data: &[u8]) -> R<Frame> {
        let Stated { width, height, color, .. } = self.stated(data)?;
        let (depth, chroma_format, planes) = match self {
            // Only one field of the picture that the file states.
            Coding::Jpeg(_, rows) if *rows > 1 && [*rows / 2, rows.div_ceil(2)].contains(&(height as u16)) => return Err(fields()),
            Coding::Jpeg(..) => jpeg_planes(data)?,
            Coding::Png(_) => png_planes(data)?,
        };
        Ok(Frame {
            source_index: number,
            random_access: true,
            width,
            height,
            depths: [depth; 2],
            chroma_format,
            planes,
            color,
            sample_aspect: None,
            is_interlaced: false,
        })
    }
}

type Planes = (u32, u32, Vec<Vec<u16>>);

/// The number of bits, the chroma format of H.264, and the planes.
fn jpeg_planes(data: &[u8]) -> R<Planes> {
    let (image, used) = jpeg::Decoder::with_usual_tables().next_frame(data)?;
    // Behind the picture, cameras leave anything. A second one is the other field. Zeros or
    // FF bytes can stand in front of it.
    let padding = data[used..].iter().take_while(|byte| matches!(byte, 0 | 0xFF)).count();
    if data[used + padding..].starts_with(&[0xD8, 0xFF]) && data[used + padding - 1] == 0xFF {
        return Err(fields());
    }
    let format = match &image.planes[..] {
        [_] => 0,
        [first, second, third] if (second.h, second.v) == (third.h, third.v) => match (first.h, first.v, second.h, second.v) {
            (h, v, across, down) if (h, v) == (across, down) => 3,
            (h, v, across, down) if (h, v) == (2 * across, 2 * down) => 1,
            (h, v, across, down) if (h, v) == (2 * across, down) => 2,
            (h, v, across, down) if (h, v) == (across, 2 * down) => 4,
            _ => 5,
        },
        _ => 5,
    };
    if format == 5 {
        let factors = image.planes.iter().map(|plane| format!("{}x{}", plane.h, plane.v)).collect::<Vec<_>>().join(", ");
        return Err(unsupported("unsupported_chroma_format", &format!("the JPEG picture has the sampling factors {factors}")));
    }
    Ok((8, format, image.planes.into_iter().map(|plane| plane.data.into_iter().map(u16::from).collect()).collect()))
}

/// The planes G, B and R, and if parts of the picture are transparent, how opaque it is.
fn png_planes(data: &[u8]) -> R<Planes> {
    let head = png::Head::read(data)?;
    let image = png::decode(&data[..head.end])?;
    let [frame] = &image.frames[..] else { return Err(animated()) };
    if image.plays.is_some() {
        return Err(animated());
    }
    let plane = |channel: usize| -> Vec<u16> {
        match image.depth {
            8 => frame.pixels.as_chunks::<4>().0.iter().map(|pixel| pixel[channel] as u16).collect(),
            _ => frame.pixels.as_chunks::<8>().0.iter().map(|pixel| u16::from_be_bytes([pixel[2 * channel], pixel[2 * channel + 1]])).collect(),
        }
    };
    let mut planes = vec![plane(1), plane(2), plane(0)];
    let opaque = if image.depth == 8 { 255 } else { u16::MAX };
    let alpha = plane(3);
    if alpha.iter().any(|&value| value != opaque) {
        planes.push(alpha);
    }
    Ok((image.depth as u32, 3, planes))
}

fn fields() -> PErr {
    unsupported("interlaced_not_supported", "a sample has two JPEG pictures, which are the fields of one")
}

/// The shape of a pixel, from how many there are for a length across and down. `None` if it
/// is a square, or if there is no such number. `pasp` has the same form.
pub(crate) fn pixel(across: u32, down: u32) -> Option<(u32, u32)> {
    let common = greatest_divisor(across, down);
    (across != down && across > 0 && down > 0).then(|| (down / common, across / common))
}

fn greatest_divisor(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { greatest_divisor(b, a % b) }
}

fn animated() -> PErr {
    unsupported("unsupported_format", "the PNG picture is an animation")
}

fn is_png(start: &[u8]) -> bool {
    start.starts_with(b"\x89PNG\r\n\x1A\n")
}

fn is_jpeg(start: &[u8]) -> bool {
    start.starts_with(&[0xFF, 0xD8, 0xFF])
}

/// Whether `source` is a file with a picture that is read here.
pub fn is_image<S: Source + ?Sized>(source: &S) -> R<bool> {
    let start = source.bytes(0, 8)?;
    Ok(is_png(&start) || is_jpeg(&start))
}

/// The largest file that is read. No picture within the limits of the decoders comes near it.
const LARGEST: u64 = 1 << 30;

/// The file as a movie with one picture, which has no duration of its own.
pub fn read(input: Input) -> R<(Input, Foreign)> {
    let length = input.length();
    if length > LARGEST {
        return Err(unsupported("unsupported_format", "the file of the picture has more than 1 GiB"));
    }
    let data = input.bytes(0, length as usize)?;
    let (format, typ, size, end, matrix, pixel, left_out) = if is_png(&data) {
        let head = png::Head::read(&data)?;
        if head.is_animated {
            return Err(animated());
        }
        ("png", b"png ", (head.width, head.height), head.end, turned(head.orientation, head.width, head.height), head.pixel, head.left_out)
    } else {
        let head = jpeg::Head::read(&data)?;
        if data[head.end..].starts_with(&[0xFF, 0xD8, 0xFF]) && !head.has_others {
            return Err(unsupported("unsupported_format", "the file has several JPEG pictures, one behind the other, and does not say when they are shown"));
        }
        ("jpeg", b"jpeg", (head.width, head.height), head.end, turned(head.orientation, head.width, head.height), head.pixel, head.left_out)
    };
    let (Ok(width), Ok(height)) = (u16::try_from(size.0), u16::try_from(size.1)) else {
        return Err(unsupported("dimensions_exceeded", &format!("the picture has {}x{} pixels, and more than 65535 in a direction", size.0, size.1)));
    };
    let mut samples = Samples::default();
    samples.push(1, &Sample { offset: 0, size: end as u32, time: 0, duration: 1, shift: 0, sync: true, depends: 0, entry: 0 });
    let track = ForeignTrack {
        handler: *b"vide",
        entry: new_entries::pictures(typ, &[], &PictureFacts { width, height, pixel, ..PictureFacts::default() })?,
        timescale: 1,
        played: vec![Played { start: 0, media: 0, length: 1 }],
        samples,
        size: (width as f64, height as f64),
        matrix,
        language: *b"und",
        language_tag: None,
        name: String::new(),
        is_enabled: true,
        groups: Vec::new(),
    };
    let (movie, _) = foreign::movie(input.part(0..end as u64), vec![track], Facts::default())?;
    Ok((movie, Foreign { format, size: length, unrecognized: length - end as u64, left_out }))
}

/// The matrix for an orientation of Exif (CIPA DC-008, tag 0112): what the first row and the
/// first column of the stored picture are in the one that is shown.
fn turned(orientation: u16, width: usize, height: usize) -> [f64; 6] {
    let (w, h) = (width as f64, height as f64);
    match orientation {
        2 => [-1.0, 0.0, 0.0, 1.0, w, 0.0],
        3 => [-1.0, 0.0, 0.0, -1.0, w, h],
        4 => [1.0, 0.0, 0.0, -1.0, 0.0, h],
        5 => [0.0, 1.0, 1.0, 0.0, 0.0, 0.0],
        6 => [0.0, 1.0, -1.0, 0.0, h, 0.0],
        7 => [0.0, -1.0, -1.0, 0.0, h, w],
        8 => [0.0, -1.0, 1.0, 0.0, 0.0, w],
        _ => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
    }
}

/// The error of those that have nothing to put behind a picture.
pub fn transparent() -> PErr {
    unsupported("unsupported_format", "the picture is transparent in parts, and what shines through is not known")
}

/// The error of those that need a time for what they do.
pub fn refused() -> PErr {
    unsupported("unsupported_format", "the file is a single picture, which has no duration")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::movie::Movie;
    use crate::picture;
    use crate::probe;
    use crate::test_files::TestFile;
    use crate::video::Config;

    const SIZE: (usize, usize) = (6, 4);

    fn jpeg_with(factors: [(usize, usize); 3]) -> Vec<u8> {
        let most = (factors.iter().map(|f| f.0).max().unwrap(), factors.iter().map(|f| f.1).max().unwrap());
        let plane = |(h, v): (usize, usize)| jpeg::Plane { h, v, data: vec![90; (SIZE.0 * h).div_ceil(most.0) * (SIZE.1 * v).div_ceil(most.1)] };
        jpeg::encode(&jpeg::Image { width: SIZE.0, height: SIZE.1, planes: factors.map(plane).to_vec() }, 100, false).unwrap()
    }

    fn with_orientation(value: u8) -> Vec<u8> {
        let picture = jpeg_with([(2, 2), (1, 1), (1, 1)]);
        let exif = [&b"\xFF\xE1\0\x22Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0"[..], &[value], &[0; 6]].concat();
        [&picture[..2], &exif, &picture[2..]].concat()
    }

    fn png_of(channels: usize, value: u8) -> Vec<u8> {
        png::encode_pixels(SIZE.0, SIZE.1, channels, &vec![value; SIZE.0 * SIZE.1 * channels])
    }

    #[test]
    fn a_file_with_a_picture_is_a_movie_without_a_duration() {
        for (file, format, codec) in [(jpeg_with([(1, 1); 3]), "jpeg", "mjpeg"), (png_of(3, 7), "png", "png")] {
            let file = TestFile::new(&[&file[..], b"behind"].concat());
            let report = probe::probe(file.path()).unwrap();
            assert_eq!((report.format.format_name, report.format.duration, report.format.unrecognized_bytes), (format, None, 6));
            let stream = &report.streams[0];
            assert_eq!((&*stream.codec_name, stream.width, stream.height, stream.duration), (codec, Some(6), Some(4), None));
            assert_eq!((stream.avg_frame_rate, stream.bit_rate, stream.start_time), (None, None, Some(0.0)));
            assert_eq!(Movie::open(file.path()).err().map(|e| e.category), Some("unsupported_format".to_string()));
            assert!(picture::open(Input::open(file.path()).unwrap(), 1).is_err());
            let (movie, index) = picture::open_any(Input::open(file.path()).unwrap(), 1).unwrap();
            assert!(matches!(picture::configuration(&movie, &movie.tracks[index], 0), Ok(Config::Single(_))));
        }
    }

    #[test]
    fn the_orientation_of_a_photo_is_that_of_its_track() {
        // What a camera states, clockwise degrees, and whether it is mirrored before (CIPA DC-008).
        let known = [(1, 0.0, false), (2, 0.0, true), (3, 180.0, false), (4, 180.0, true), (5, 270.0, true), (6, 90.0, false), (7, 90.0, true), (8, 270.0, false)];
        for (value, rotation, mirrored) in known {
            let report = probe::probe(TestFile::new(&with_orientation(value)).path()).unwrap();
            let turn = report.streams[0].turn.unwrap();
            assert_eq!((turn.rotation, turn.mirrored), (rotation, mirrored), "{value}");
            assert_eq!(report.streams[0].display, Some(if value > 4 { (4, 6) } else { (6, 4) }), "{value}");
            // The picture lies where the movie begins.
            let (movie, index) = picture::open_any(Input::from(with_orientation(value)), 1).unwrap();
            let ([a, b, _, c, d, _, x, y, _], w, h) = movie.display(index).unwrap();
            let corner = |p: f64, q: f64| (a * p + c * q + x, b * p + d * q + y);
            let all = [corner(0.0, 0.0), corner(w, 0.0), corner(0.0, h), corner(w, h)];
            let least = all.iter().fold((f64::MAX, f64::MAX), |least, one| (least.0.min(one.0), least.1.min(one.1)));
            assert_eq!(least, (0.0, 0.0), "{value}");
        }
    }

    #[test]
    fn each_kind_of_samples_gets_its_number() {
        let coding = Coding::Jpeg(ColorInfo::default(), 4);
        for (factors, format) in [([(1, 1); 3], 3), ([(2, 2), (1, 1), (1, 1)], 1), ([(2, 1), (1, 1), (1, 1)], 2), ([(1, 2), (1, 1), (1, 1)], 4), ([(2, 2), (1, 2), (1, 2)], 2)] {
            let frame = coding.decode(3, &jpeg_with(factors)).unwrap();
            assert_eq!((frame.source_index, frame.chroma_format, frame.depths), (3, format, [8, 8]), "{factors:?}");
            assert!(frame.planes.iter().flatten().all(|&value| value == 90));
        }
        for factors in [[(4, 1), (1, 1), (1, 1)], [(2, 2), (1, 1), (1, 2)]] {
            assert_eq!(coding.decode(0, &jpeg_with(factors)).err().unwrap().code, "unsupported_chroma_format");
        }
        let one = jpeg_with([(1, 1); 3]);
        let two = one.repeat(2);
        for (rows, sample) in [(4, two.clone()), (4, [&one[..], &[0; 5], &one].concat()), (4, [&one[..], &[0xFF; 2], &one].concat()), (8, one.clone()), (9, one.clone())] {
            assert_eq!(Coding::Jpeg(ColorInfo::default(), rows).decode(0, &sample).err().unwrap().code, "interlaced_not_supported");
        }
        assert!(coding.decode(0, &[&one[..], &[0; 5], &one[1..]].concat()).is_ok());
        assert!(read(Input::from(two)).is_err());
    }

    #[test]
    fn the_colours_are_those_of_the_picture_and_then_of_the_movie() {
        let file = ColorInfo { colour_primaries: Some(1), transfer_characteristics: Some(1), matrix_coefficients: Some(1), ..ColorInfo::default() };
        let marked = jpeg_with([(1, 1); 3]);
        let plain = [&marked[..2], &marked[20..]].concat();
        for (data, matrix) in [(&marked, 6), (&plain, 1)] {
            let color = Coding::Jpeg(file, 4).stated(data).unwrap().color;
            assert_eq!((color.matrix_coefficients, color.full_range, color.colour_primaries), (Some(matrix), true, Some(1)));
            assert_eq!(color.chroma_location, Some(1));
        }
        assert_eq!(Coding::Jpeg(ColorInfo::default(), 4).stated(&plain).unwrap().color.matrix_coefficients, Some(6));
        let color = Coding::Png(file).stated(&png_of(3, 0)).unwrap().color;
        assert_eq!((color.matrix_coefficients, color.full_range), (Some(0), true));
    }

    #[test]
    fn transparency_is_kept_only_where_there_is_some() {
        let coding = Coding::Png(ColorInfo::default());
        let planes = |data: &[u8]| coding.decode(0, data).unwrap().planes;
        assert_eq!(planes(&png_of(4, 255)).len(), 3);
        assert_eq!(planes(&png_of(4, 254))[3], [254; 24]);
        // G, B and R.
        let pixels: Vec<u8> = (0..24).flat_map(|i| [i, 100 + i, 200 + i]).collect();
        let planes = planes(&png::encode_pixels(6, 4, 3, &pixels));
        assert_eq!([planes[0][5], planes[1][5], planes[2][5]], [105, 205, 5]);
    }

    #[test]
    fn damaged_files_are_refused() {
        for file in [jpeg_with([(2, 2), (1, 1), (1, 1)]), png_of(3, 9)] {
            for end in 3..file.len() {
                assert!(read(Input::from(file[..end].to_vec())).is_err() || end < 8, "{end}");
            }
        }
    }
}
