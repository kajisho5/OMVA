//! Pictures that are coded one by one, as JPEG (ITU-T T.81), PNG, WebP and JPEG 2000: those of
//! a movie, and files with a single one, which are read as a movie of one picture (movie model
//! specification, §3.6). Animations in GIF and WebP are movies as well.

use crate::h264::{ColorInfo, Stated};
use crate::hevc::Frame;
use crate::input::{Input, Source};
use crate::movie::{Sample, Samples};
use crate::mux::foreign::{self, Facts, Foreign, ForeignTrack, Played};
use crate::mux::new_entries::{self, PictureFacts};
use std::ops::Range;
use crate::mux::boxes::boxed;
use crate::video;
use crate::{corrupt, gif, image_formats, jpeg, jpeg2000, png, unsupported, webp, PErr, R};

/// The codecs, with the colours that the file states around the pictures, and for JPEG the
/// number of rows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Coding {
    Jpeg(ColorInfo, u16),
    Png(ColorInfo),
    Webp(ColorInfo),
    Jpeg2000(ColorInfo),
    /// A format that only files have, and the width and the height.
    Other(image_formats::Format, u32, u32),
}

/// Red, green and blue with all values.
pub const RGB: ColorInfo = ColorInfo {
    colour_primaries: None,
    transfer_characteristics: None,
    matrix_coefficients: Some(0),
    full_range: true,
    chroma_location: None,
};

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
            Coding::Other(_, width, height) => (*width as usize, *height as usize, RGB),
            Coding::Jpeg(file, _) => {
                let head = jpeg::Head::read(data)?;
                (head.width, head.height, completed(jpeg_color(&head, file), file))
            }
            Coding::Png(file) => {
                let head = png::Head::read(data)?;
                (head.width, head.height, completed(png_color(&head), file))
            }
            Coding::Webp(file) => {
                let (width, height, is_lossy) = webp::still_size(data)?;
                // Its lossy pictures are those of VP8 (RFC 9649 §2.5).
                (width, height, completed(if is_lossy { video::VP8_COLOR } else { RGB }, file))
            }
            Coding::Jpeg2000(file) => {
                let look = jpeg2000::look(data)?;
                let color = match is_rgb(&look, data)? {
                    true => RGB,
                    // sYCC (IEC 61966-2-1, Amendment 1) has the matrix of BT.601.
                    false => ColorInfo { matrix_coefficients: Some(6), ..RGB },
                };
                (look.width, look.height, completed(color, file))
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
            Coding::Webp(_) => webp_planes(data)?,
            Coding::Jpeg2000(_) => jpeg2000_planes(data)?,
            Coding::Other(format, ..) => other_planes(*format, data, (width as usize, height as usize))?,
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
    Ok((image.depth as u32, 3, planes_of_png(&frame.pixels, image.depth)))
}

/// The planes G, B and R of the pixels of a PNG picture with 8 or 16 bits, and the last one if
/// it is transparent somewhere.
pub(crate) fn planes_of_png(pixels: &[u8], depth: u8) -> Vec<Vec<u16>> {
    let plane = |channel: usize| -> Vec<u16> {
        match depth {
            8 => pixels.as_chunks::<4>().0.iter().map(|pixel| pixel[channel] as u16).collect(),
            _ => pixels.as_chunks::<8>().0.iter().map(|pixel| u16::from_be_bytes([pixel[2 * channel], pixel[2 * channel + 1]])).collect(),
        }
    };
    let mut planes = vec![plane(1), plane(2), plane(0)];
    let opaque = if depth == 8 { 255 } else { u16::MAX };
    let alpha = plane(3);
    if alpha.iter().any(|&value| value != opaque) {
        planes.push(alpha);
    }
    planes
}

/// The planes G, B and R of pixels with the channels R, G, B and A, and the last one if it says
/// something.
pub(crate) fn planes_of(rgba: &[u8]) -> Vec<Vec<u16>> {
    let pixels = rgba.as_chunks::<4>().0;
    let plane = |channel: usize| pixels.iter().map(|pixel| pixel[channel] as u16).collect();
    let mut planes = vec![plane(1), plane(2), plane(0)];
    if pixels.iter().any(|pixel| pixel[3] != 255) {
        planes.push(plane(3));
    }
    planes
}

/// The picture of a format that only files have. Amounts of light become values of sRGB.
fn other_planes(format: image_formats::Format, data: &[u8], size: (usize, usize)) -> R<Planes> {
    let (image, image_formats::Facts { is_light, .. }) = image_formats::open(format, data)?;
    if (image.width, image.height) != size {
        return Err(corrupt("invalid_bitstream", "the picture has another size than its file stated before"));
    }
    // Values of 8 bits are kept as they are.
    let is_short = |value: f32| ((value * 255.0).round() / 255.0 - value).abs() < 1e-6;
    let depth = if !is_light && image.pixels.iter().flatten().all(|&value| is_short(value)) { 8 } else { 16 };
    let most = ((1u32 << depth) - 1) as f32;
    let plain = |value: f32| (value.clamp(0.0, 1.0) * most).round() as u16;
    let plane = |channel: usize| image.pixels.iter().map(|pixel| if is_light && channel < 3 { image_formats::value_of(pixel[channel]) } else { plain(pixel[channel]) }).collect();
    let mut planes: Vec<Vec<u16>> = vec![plane(1), plane(2), plane(0)];
    if image.pixels.iter().any(|pixel| pixel[3] != 1.0) {
        planes.push(plane(3));
    }
    Ok((depth, 3, planes))
}

fn webp_planes(data: &[u8]) -> R<Planes> {
    Ok(match webp::still(data)?.2 {
        webp::Coded::Lossless(rgba) => (8, 3, planes_of(&rgba)),
        webp::Coded::Lossy(planes, alpha) => {
            let alpha = alpha.filter(|alpha| alpha.iter().any(|&value| value != 255));
            (8, 1, planes.into_iter().chain(alpha).map(|plane| plane.into_iter().map(u16::from).collect()).collect())
        }
    })
}

/// Whether the planes of a JPEG 2000 are R, G and B. A codestream alone does not say so. Its
/// three components are taken for these colours, unless two of them have fewer samples.
fn is_rgb(look: &jpeg2000::Look, data: &[u8]) -> R<bool> {
    Ok(match look.colours {
        Some(17 | 18) => false,
        Some(_) => look.coloured == 3,
        None => look.channels == 3 && jpeg2000::plane_sizes(data)?.iter().all(|&size| size == (look.width, look.height)),
    })
}

fn jpeg2000_planes(data: &[u8]) -> R<Planes> {
    let look = jpeg2000::look(data)?;
    let has_alpha = look.channels == look.coloured + 1 && look.has_opacity;
    if !matches!(look.coloured, 1 | 3) || look.channels != look.coloured + has_alpha as usize {
        let message = format!("the JPEG 2000 picture has {} channels, and does not say what all of them are", look.channels);
        return Err(unsupported("unsupported_format", &message));
    }
    let sizes = jpeg2000::plane_sizes(data)?;
    let halves = |(width, height): (usize, usize)| (width == look.width.div_ceil(2), height == look.height.div_ceil(2));
    let mut format = match &sizes[..look.coloured] {
        [_] => 0,
        [_, blue, red] if blue == red => match halves(*blue) {
            _ if *blue == (look.width, look.height) => 3,
            (true, true) => 1,
            (true, false) if blue.1 == look.height => 2,
            (false, true) if blue.0 == look.width => 4,
            _ => 5,
        },
        _ => 5,
    };
    let is_rgb = is_rgb(&look, data)?;
    let is_full = |index: usize| sizes[index] == (look.width, look.height);
    if format == 5 || is_rgb && format != 3 || !is_full(0) || has_alpha && !is_full(look.coloured) {
        return Err(unsupported("unsupported_chroma_format", "the components of the JPEG 2000 picture have sizes that do not fit together"));
    }
    let image = jpeg2000::decode(data)?;
    let mut planes = image.planes;
    if is_rgb {
        planes.rotate_left(1);
        // G, B, R, or with alpha G, B, A, R.
        if has_alpha {
            planes.swap(2, 3);
        }
    }
    let depth = image.depth.max(8);
    let mut planes = in_eight(planes, image.depth, format != 0 && !is_rgb);
    if has_alpha {
        let most = ((1u32 << depth) - 1) as u16;
        let alpha = planes.pop().unwrap_or_default();
        if alpha.iter().any(|&value| value != most) {
            if planes.len() == 1 {
                let gray = vec![1 << (depth - 1); planes[0].len()];
                planes.extend([gray.clone(), gray]);
                format = 3;
            }
            planes.push(alpha);
        }
    }
    Ok((depth as u32, format, planes))
}

/// Samples with fewer than 8 bits as those with 8, which the other programs need at least.
/// The planes 1 and 2 can be those of sYCC, whose middle stands for no colour.
fn in_eight(mut planes: Vec<Vec<u16>>, depth: u8, has_chroma: bool) -> Vec<Vec<u16>> {
    if depth < 8 {
        let most = (1 << depth) - 1;
        for (index, plane) in planes.iter_mut().enumerate() {
            let (middle, wanted) = if has_chroma && matches!(index, 1 | 2) { (1 << (depth - 1), 128) } else { (0, 0) };
            for value in plane {
                let scaled = ((*value as i32 - middle) * 510 + most).div_euclid(2 * most) + wanted;
                *value = scaled.clamp(0, 255) as u16;
            }
        }
    }
    planes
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

fn is_gif(start: &[u8]) -> bool {
    start.starts_with(b"GIF8")
}

fn is_webp(start: &[u8]) -> bool {
    start.starts_with(b"RIFF") && start.get(8..12) == Some(b"WEBP")
}

/// A JP2 file, whose boxes are those of a movie, or a codestream alone.
pub fn is_jpeg2000(start: &[u8]) -> bool {
    start.starts_with(b"\0\0\0\x0CjP  \r\n\x87\n\0\0\0") && start.get(16..24) == Some(b"ftypjp2 ") || start.starts_with(&[0xFF, 0x4F, 0xFF, 0x51])
}

/// Whether `source` is a file with pictures that is read here.
pub fn is_image<S: Source + ?Sized>(source: &S) -> R<bool> {
    let start = source.bytes(0, 24)?;
    Ok([is_png, is_jpeg, is_gif, is_webp, is_jpeg2000].iter().any(|is_it| is_it(&start)) || image_formats::recognize(source)?.is_some())
}

/// The largest file that is read. No picture within the limits of the decoders comes near it.
const LARGEST: u64 = 1 << 30;

/// The file as a movie. A single picture has no duration of its own.
pub fn read(input: Input) -> R<(Input, Foreign)> {
    let length = input.length();
    if length > LARGEST {
        return Err(unsupported("unsupported_format", "the file of the picture has more than 1 GiB"));
    }
    let data = input.bytes(0, length as usize)?;
    if let Some(format) = image_formats::recognize(&input)? {
        return other(input, format, &data);
    }
    if is_gif(&data) || is_webp(&data) {
        return animation(input, &data);
    }
    let (format, typ, size, end, matrix, pixel, left_out) = if is_jpeg2000(&data) {
        let look = jpeg2000::look(&data)?;
        let profile = (look.colours == Some(0)).then_some("ICC profile");
        let left_out = profile.into_iter().chain(look.notes).map(str::to_string).collect();
        ("jpeg2000", b"jp2 ", (look.width, look.height), data.len(), turned(1, 0, 0), None, left_out)
    } else if is_png(&data) {
        let head = png::Head::read(&data)?;
        if head.is_animated {
            return animation(input, &data);
        }
        ("png", b"png ", (head.width, head.height), head.end, turned(head.orientation, head.width, head.height), head.pixel, head.left_out)
    } else {
        let head = jpeg::Head::read(&data)?;
        if data[head.end..].starts_with(&[0xFF, 0xD8, 0xFF]) && !head.has_others {
            return Err(unsupported("unsupported_format", "the file has several JPEG pictures, one behind the other, and does not say when they are shown"));
        }
        ("jpeg", b"jpeg", (head.width, head.height), head.end, turned(head.orientation, head.width, head.height), head.pixel, head.left_out)
    };
    let mut samples = Samples::default();
    samples.push(1, &Sample { offset: 0, size: end as u32, time: 0, duration: 1, shift: 0, sync: true, depends: 0, entry: 0 });
    let track = track(typ, &[], size, pixel, matrix, 1, samples)?;
    let (movie, _) = foreign::movie(input.part(0..end as u64), vec![track], Facts::default())?;
    Ok((movie, Foreign { format, size: length, unrecognized: length - end as u64, left_out }))
}

/// A file of a format without any animations, with one picture in all of the file.
fn other(input: Input, format: image_formats::Format, data: &[u8]) -> R<(Input, Foreign)> {
    let (image, image_formats::Facts { pixel, left_out, .. }) = image_formats::open(format, data)?;
    let mut samples = Samples::default();
    samples.push(1, &Sample { offset: 0, size: data.len() as u32, time: 0, duration: 1, shift: 0, sync: true, depends: 0, entry: 0 });
    let name = format.names().0;
    let config = header(name.as_bytes(), &[image.width as u32, image.height as u32].map(u32::to_be_bytes).concat())?;
    let track = track(b"mkv ", &config, (image.width, image.height), pixel, turned(1, 0, 0), 1, samples)?;
    let (movie, _) = foreign::movie(input, vec![track], Facts::default())?;
    Ok((movie, Foreign { format: name, size: data.len() as u64, unrecognized: 0, left_out }))
}

fn track(typ: &[u8; 4], config: &[u8], size: (usize, usize), pixel: Option<(u32, u32)>, matrix: [f64; 6], timescale: u32, samples: Samples) -> R<ForeignTrack> {
    let (Ok(width), Ok(height)) = (u16::try_from(size.0), u16::try_from(size.1)) else {
        return Err(unsupported("dimensions_exceeded", &format!("the picture has {}x{} pixels, and more than 65535 in a direction", size.0, size.1)));
    };
    Ok(ForeignTrack {
        handler: *b"vide",
        entry: new_entries::pictures(typ, config, &PictureFacts { width, height, pixel, ..PictureFacts::default() })?,
        timescale,
        played: vec![Played { start: 0, media: 0, length: samples.length() as i64 }],
        samples,
        size: (width as f64, height as f64),
        matrix,
        language: *b"und",
        language_tag: None,
        name: String::new(),
        is_enabled: true,
        groups: Vec::new(),
    })
}

/// The names of the codecs of animations, and the box with what their decoders begin with. No
/// format of movies has such tracks, so there is no sample entry of their own.
pub const GIF: &[u8] = b"GIF";
pub const APNG: &[u8] = b"APNG";
pub const WEBP: &[u8] = b"WEBP";
pub const HEADER: &[u8; 4] = b"omvh";

/// A picture of an animation: its bytes, for how long it is shown, and whether decoding can
/// begin with it.
type Part = (Range<usize>, u32, bool);

/// A GIF, APNG or WebP file with one or more pictures.
fn animation(input: Input, data: &[u8]) -> R<(Input, Foreign)> {
    let length = input.length();
    let (format, timescale, size, end, loops);
    let (typ, config, parts, pixel, mut orientation, mut left_out): (_, _, Vec<Part>, _, _, Vec<String>);
    if is_gif(data) {
        let file = gif::layout(data)?;
        (format, timescale, size, end, loops) = ("gif", 100, (file.width, file.height), file.end, file.loops.map(u32::from));
        (typ, config) = (b"mkv ", header(GIF, &data[..file.header])?);
        parts = file.parts.iter().map(|part| (part.start..part.end, part.delay_cs as u32, part.is_whole)).collect();
        pixel = if file.aspect == 0 { None } else { self::pixel(64, file.aspect as u32 + 15) };
        (orientation, left_out) = (1, file.notes.iter().map(|note| note.to_string()).collect());
    } else if is_png(data) {
        let head = png::Head::read(data)?;
        let file = png::animated::layout(&data[..head.end])?;
        if matches!(head.color, Some((_, 16 | 18))) {
            return Err(unsupported("unsupported_format", "the animation has a high dynamic range (PQ or HLG), which is not converted yet"));
        }
        let units = units(file.parts.iter().map(|part| part.delay.1));
        (format, timescale, size, end, loops) = ("apng", units, (head.width, head.height), head.end, Some(file.plays));
        (typ, config) = (b"mkv ", header(APNG, &file.header)?);
        let ticks = |(above, below): (u32, u32)| ((2 * above as u64 * units as u64 + below as u64) / (2 * below as u64)) as u32;
        parts = file.parts.into_iter().map(|part| (part.place, ticks(part.delay), part.is_whole)).collect();
        (pixel, orientation, left_out) = (head.pixel, head.orientation, head.left_out);
        left_out.extend(file.has_poster.then(|| "the picture for programs without animations".to_string()));
        left_out.extend(head.color.filter(|color| !matches!(color, (1, 1 | 6 | 13 | 14 | 15))).map(|_| "cICP".to_string()));
    } else {
        let file = webp::layout(data)?;
        (format, timescale, size, end, loops) = ("webp", 1000, (file.width, file.height), file.end, file.loops.map(u32::from));
        (typ, config) = match loops {
            None => (b"webp", Vec::new()),
            Some(_) => (b"mkv ", header(WEBP, &[file.width as u32, file.height as u32].map(u32::to_be_bytes).concat())?),
        };
        parts = file.parts.iter().map(|part| (part.data.clone(), part.duration_ms, part.is_whole)).collect();
        (pixel, orientation, left_out) = (None, 1, Vec::new());
        if let Some(place) = file.exif {
            let exif = &data[place];
            orientation = jpeg::orientation(exif.strip_prefix(b"Exif\0\0").unwrap_or(exif)).unwrap_or(1);
            left_out.push("Exif".to_string());
        }
        left_out.extend(file.has_xmp.then(|| "XMP".to_string()));
        left_out.extend(file.has_profile.then(|| "ICC profile".to_string()));
    }
    // Nobody can see pictures of a hundredth of a second, and browsers show those that ask for
    // it ten times as long (RFC 9649 §2.7.1.1 mentions this).
    let (shortest, usual) = (timescale / 100, timescale / 10);
    let is_short = |&(_, duration, _): &Part| duration <= shortest;
    let is_still = parts.len() == 1;
    if !is_still {
        left_out.extend(match loops {
            Some(0) => Some("repetition without end".to_string()),
            // GIF counts what comes after the first time, WebP (RFC 9649 §2.7.1.1) and APNG
            // (§11.3.6.1) every time.
            Some(times) => match times - (format != "gif") as u32 {
                0 => None,
                1 => Some("repetition (once)".to_string()),
                times => Some(format!("repetition ({times} times)")),
            },
            None => None,
        });
        left_out.extend(parts.iter().any(is_short).then(|| "durations of 0.01 s or less, for which 0.1 s count".to_string()));
    }
    let (mut samples, mut time) = (Samples::default(), 0);
    for (number, part) in parts.iter().enumerate() {
        let (place, duration, is_whole) = part;
        let duration = if is_still { 1 } else if is_short(part) { usual } else { *duration };
        let sync = number == 0 || *is_whole;
        samples.push(1, &Sample { offset: place.start as u64, size: place.len() as u32, time, duration, shift: 0, sync, depends: 0, entry: 0 });
        time += duration as i64;
    }
    let track = track(typ, &config, size, pixel, turned(orientation, size.0, size.1), timescale, samples)?;
    let (movie, _) = foreign::movie(input.part(0..end as u64), vec![track], Facts::default())?;
    Ok((movie, Foreign { format, size: length, unrecognized: length - end as u64, left_out }))
}

/// A timescale for durations that are fractions with these numbers below. Hundredths of a
/// second are whole as well. If none of up to 60000 fits all of them, they are rounded to
/// that, which is less than a hundredth of a millisecond. The longest one, 65535 s, still fits
/// into 32 bits.
fn units(below: impl Iterator<Item = u32>) -> u32 {
    let mut units = 100u64;
    for number in below.map(|number| number.max(1) as u64) {
        let (mut a, mut b) = (units, number);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        units *= number / a;
        if units > 60_000 {
            return 60_000;
        }
    }
    units as u32
}

fn header(codec: &[u8], content: &[u8]) -> R<Vec<u8>> {
    Ok([boxed(b"mkvc", codec)?, boxed(HEADER, content)?].concat())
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

    /// Pictures of one colour each, which change all pixels or only the left half.
    fn animation_of(is_gif: bool, loops: Option<u16>, durations: &[u16]) -> (Vec<u8>, Vec<Vec<u8>>) {
        let rows = |left: u8, right: u8| [[left, 0, 0, 255].repeat(3), [right, 0, 0, 255].repeat(3)].concat().repeat(4);
        let pictures: Vec<Vec<u8>> = (0..durations.len()).map(|i| rows(10 * i as u8, if i == 1 { 0 } else { 10 * i as u8 })).collect();
        let (width, height) = SIZE;
        let pairs = || pictures.iter().cloned().zip(durations.iter().copied());
        let file = match is_gif {
            true => gif::encode(&gif::Image { width, height, loops, frames: pairs().map(|(rgba, delay_cs)| gif::Frame { rgba, delay_cs }).collect() }),
            false => webp::encode(&webp::Image {
                width, height, loops, background: [1, 2, 3, 4],
                frames: pairs().map(|(rgba, duration)| webp::Frame { rgba, duration_ms: duration as u32 }).collect(),
            }),
        };
        (file.unwrap(), pictures)
    }

    #[test]
    fn an_animation_is_a_movie_with_the_times_of_its_file() {
        for (is_gif, name, unit, short) in [(true, "gif", 100, 1), (false, "webp", 1000, 10)] {
            let (once, seven) = if is_gif { (Some("repetition (once)"), "repetition (7 times)") } else { (None, "repetition (6 times)") };
            for (loops, said) in [(Some(0), Some("repetition without end")), (Some(1), once), (Some(7), Some(seven))] {
                let (file, pictures) = animation_of(is_gif, loops, &[25, 0, short, short + 1, 40]);
                let file = TestFile::new(&[&file[..], b"behind"].concat());
                let report = probe::probe(file.path()).unwrap();
                let stream = &report.streams[0];
                assert_eq!((report.format.format_name, report.format.unrecognized_bytes), (name, 6));
                assert_eq!((&*stream.codec_name, stream.width, stream.height), (name, Some(6), Some(4)));
                let note = "durations of 0.01 s or less, for which 0.1 s count";
                assert_eq!(report.format.left_out, said.into_iter().chain([note]).collect::<Vec<_>>());
                let (movie, index) = picture::open(Input::open(file.path()).unwrap(), 1).unwrap();
                let track = &movie.tracks[index];
                let usual = unit as u32 / 10;
                assert_eq!(track.timescale, unit as u32);
                assert_eq!(track.samples.range(0..5).map(|sample| sample.duration).collect::<Vec<_>>(), [25, usual, usual, short as u32 + 1, 40]);
                // Every picture, as frame gets it: from the last one that needs no other.
                let config = picture::configuration(&movie, track, 0).unwrap();
                for (number, rgba) in pictures.iter().enumerate() {
                    let samples = picture::samples_for(&movie, track, number, picture::Units::of(&config).unwrap()).unwrap();
                    let units = samples.iter().map(|(_, sample)| picture::access_unit(&movie, sample));
                    let (_, frame) = video::decode_last(&config, units, track.timescale).unwrap();
                    let [green, blue, red] = &frame.planes[..3] else { unreachable!() };
                    for (i, pixel) in rgba.as_chunks::<4>().0.iter().enumerate() {
                        let at = i / 6 * red.stride as usize + i % 6;
                        assert_eq!([red.data[at], green.data[at], blue.data[at]], pixel[..3], "{name} {number} {i}");
                    }
                }
                let error = crate::mux::check_input(&movie, None, |_, _| true).unwrap_err();
                assert_eq!(error.code, "unsupported_codec");
                assert!(error.message.contains("convert"), "{}", error.message);
                assert!(crate::mux::check_input(&movie, None, |_, _| false).is_ok());
            }
            // One picture is no movie, whatever its duration.
            let (file, _) = animation_of(is_gif, None, &[if is_gif { 25 } else { 0 }]);
            let report = probe::probe(TestFile::new(&file).path()).unwrap();
            assert_eq!((report.format.duration, report.format.left_out.len()), (None, 0), "{name}");
            assert!(Movie::read_input(Input::from(file)).is_err());
        }
    }

    #[test]
    fn a_still_webp_keeps_its_pixels() {
        let coding = Coding::Webp(ColorInfo::default());
        let pixels: Vec<u8> = (0..24).flat_map(|i| [i, 100 + i, 200 + i, 255 - (i == 5) as u8]).collect();
        let frames = vec![webp::Frame { rgba: pixels.clone(), duration_ms: 0 }];
        let file = webp::encode(&webp::Image { width: 6, height: 4, frames, background: [0; 4], loops: None }).unwrap();
        let movie = Movie::read_any(Input::from(file)).unwrap();
        assert_eq!(movie.format_name(), "webp");
        let sample = movie.tracks[0].samples.range(0..1).next().unwrap();
        let data = picture::access_unit(&movie, &sample).unwrap().data;
        let frame = coding.decode(0, &data).unwrap();
        assert_eq!((frame.chroma_format, frame.color.matrix_coefficients, frame.color.full_range), (3, Some(0), true));
        assert_eq!([0, 1, 2, 3].map(|plane| frame.planes[plane][5]), [105, 205, 5, 254]);
    }

    #[test]
    fn the_planes_of_jpeg_2000_mean_what_the_file_says() {
        let coding = Coding::Jpeg2000(ColorInfo::default());
        let plane = |value: u16, samples: usize| vec![value; samples];
        let picture = |depth, planes: Vec<Vec<u16>>, is_file| {
            jpeg2000::encode(&jpeg2000::Image { width: 6, height: 4, depth, planes }, is_file).unwrap()
        };
        for is_file in [true, false] {
            let file = picture(8, vec![plane(1, 24), plane(2, 24), plane(3, 24)], is_file);
            let frame = coding.decode(0, &file).unwrap();
            assert_eq!((frame.chroma_format, frame.color.matrix_coefficients), (3, Some(0)));
            assert_eq!([0, 1, 2].map(|plane| frame.planes[plane][0]), [2, 3, 1]);
            assert_eq!(read(Input::from(file)).unwrap().1.format, "jpeg2000");
            // Three bits become eight, so that the greatest value stays the greatest.
            let frame = coding.decode(0, &picture(3, vec![[0, 1, 4, 7].repeat(6)], is_file)).unwrap();
            assert_eq!((frame.chroma_format, frame.depths, &frame.planes[0][..4]), (0, [8, 8], &[0, 36, 146, 255][..]));
            let frame = coding.decode(0, &picture(12, vec![plane(4000, 24)], is_file)).unwrap();
            assert_eq!((frame.depths, frame.planes[0][7], frame.color.full_range), ([12, 12], 4000, true));
        }
        // Instead of sRGB (16), sYCC (18), and gray (17), which leaves two channels without a meaning.
        let file = picture(8, vec![plane(1, 24), plane(2, 24), plane(3, 24)], true);
        let at = file.windows(4).position(|name| name == b"colr").unwrap() + 10;
        let with = |space: u8| [&file[..at], &[space], &file[at + 1..]].concat();
        let frame = coding.decode(0, &with(18)).unwrap();
        assert_eq!((frame.color.matrix_coefficients, frame.color.full_range), (Some(6), true));
        assert_eq!([0, 1, 2].map(|plane| frame.planes[plane][0]), [1, 2, 3]);
        assert!(coding.decode(0, &with(17)).is_err());
    }

    /// The JP2 file `file` with the colour space `space`, and with `boxes` behind it in the header.
    fn jp2_with(file: &[u8], space: u8, boxes: &[u8]) -> Vec<u8> {
        let colr = file.windows(4).position(|name| name == b"colr").unwrap();
        let mut file = [&file[..colr + 10], &[space], boxes, &file[colr + 11..]].concat();
        let header = file.windows(4).position(|name| name == b"jp2h").unwrap() - 4;
        let length = u32::from_be_bytes(*file[header..].first_chunk().unwrap()) + boxes.len() as u32;
        file[header..header + 4].copy_from_slice(&length.to_be_bytes());
        file
    }

    #[test]
    fn jpeg_2000_with_few_bits_gets_no_tint() {
        let coding = Coding::Jpeg2000(ColorInfo::default());
        let picture = |depth, planes: Vec<Vec<u16>>| jpeg2000::encode(&jpeg2000::Image { width: 6, height: 4, depth, planes }, true).unwrap();
        // The middle of sYCC stands for no colour.
        let file = jp2_with(&picture(4, [15, 8, 0].map(|value| vec![value; 24]).to_vec()), 18, &[]);
        assert_eq!(coding.decode(0, &file).unwrap().planes, [vec![255; 24], vec![128; 24], vec![0; 24]]);
        // A palette with gray and opacity in 4 bits each.
        let boxes = [
            boxed(b"pclr", &[0, 2, 2, 3, 3, 5, 15, 15, 0]).unwrap(),
            boxed(b"cmap", &[0, 0, 1, 0, 0, 0, 1, 1]).unwrap(),
            boxed(b"cdef", &[0, 2, 0, 0, 0, 0, 0, 1, 0, 1, 0, 1, 0, 0]).unwrap(),
        ].concat();
        let frame = coding.decode(0, &jp2_with(&picture(1, vec![[0, 1].repeat(12)]), 17, &boxes)).unwrap();
        assert_eq!(frame.planes, [[85, 255].repeat(12), vec![128; 24], vec![128; 24], [255, 0].repeat(12)]);
    }

    /// The codestream in `file` with each sample of its component standing for 2x2 pixels.
    fn stretched(mut file: Vec<u8>) -> Vec<u8> {
        let header = file.windows(4).position(|name| name == b"ihdr").unwrap() + 4;
        let size = file.windows(4).position(|name| name == [0xFF, 0x4F, 0xFF, 0x51]).unwrap() + 8;
        for at in [header, header + 4, size, size + 4, size + 16, size + 20] {
            let value = u32::from_be_bytes(*file[at..].first_chunk().unwrap());
            file[at..at + 4].copy_from_slice(&(2 * value).to_be_bytes());
        }
        file[size + 35..size + 37].copy_from_slice(&[2, 2]);
        file
    }

    #[test]
    fn components_of_jpeg_2000_have_sizes_that_fit() {
        let coding = Coding::Jpeg2000(ColorInfo::default());
        let gray = jpeg2000::encode(&jpeg2000::Image { width: 6, height: 4, depth: 8, planes: vec![vec![1; 24]] }, true).unwrap();
        let palette = [boxed(b"pclr", &[0, 2, 3, 7, 7, 7, 1, 2, 3, 4, 5, 6]).unwrap(), boxed(b"cmap", &[0, 0, 1, 0, 0, 0, 1, 1, 0, 0, 1, 2]).unwrap()].concat();
        assert_eq!(coding.decode(0, &jp2_with(&gray, 16, &palette)).unwrap().planes, [[5; 24], [6; 24], [4; 24]]);
        for (space, boxes) in [(17, &[][..]), (16, &palette)] {
            let file = stretched(jp2_with(&gray, space, boxes));
            let look = jpeg2000::look(&file).unwrap();
            assert_eq!((look.width, look.height), (12, 8));
            assert_eq!(jpeg2000::decode(&file).unwrap().planes[0].len(), 24);
            assert!(coding.decode(0, &file).is_err_and(|error| error.code == "unsupported_chroma_format"));
        }
        // Gray from the first component, and the opacity from the second, which is smaller.
        let boxes = [
            boxed(b"pclr", &[0, 1, 1, 7, 0]).unwrap(),
            boxed(b"cmap", &[0, 0, 0, 0, 0, 1, 0, 0]).unwrap(),
            boxed(b"cdef", &[0, 2, 0, 0, 0, 0, 0, 1, 0, 1, 0, 1, 0, 0]).unwrap(),
        ].concat();
        let planes = vec![vec![7; 24], vec![9; 24], vec![0; 24]];
        let file = jpeg2000::encode(&jpeg2000::Image { width: 6, height: 4, depth: 8, planes }, true).unwrap();
        let mut file = jp2_with(&file, 17, &boxes);
        assert_eq!(coding.decode(0, &file).unwrap().planes[3], [9; 24]);
        let size = file.windows(4).position(|name| name == [0xFF, 0x4F, 0xFF, 0x51]).unwrap() + 8;
        file[size + 38..size + 40].copy_from_slice(&[2, 2]);
        assert!(coding.decode(0, &file).is_err_and(|error| error.code == "unsupported_chroma_format"));
    }

    #[test]
    fn damaged_files_are_refused() {
        let others = [animation_of(true, None, &[9]).0, animation_of(false, Some(0), &[9, 9]).0];
        for file in others.into_iter().chain([jpeg_with([(2, 2), (1, 1), (1, 1)]), png_of(3, 9)]) {
            for end in 3..file.len() {
                assert!(read(Input::from(file[..end].to_vec())).is_err() || end < 8, "{end}");
            }
        }
    }
}
