//! The video decoders behind one interface: the configuration that a sample entry
//! states, requests for frames, and the sequential form for luma samples. Which
//! samples a request has is decided in `picture.rs`.

use crate::h264::{self, AccessUnitIn, ColorInfo, DecodedFrame, Plane, Stated};
use crate::parallel::{self, Helpers};
use crate::plain_pictures;
use crate::theora_dirac_h261::h261;
use crate::{av1, corrupt, ffv1, gif, hevc, images, io_err, mpeg2, png, theora_full, unsupported, vp8, vp9, webp, PErr, R};
use std::borrow::Cow;
use std::sync::Arc;

/// What a decoder needs before the first sample.
#[derive(Debug, Clone, PartialEq)]
pub enum Config {
    H264(h264::Config),
    Hevc(HevcConfig),
    /// The OBUs of the av1C box.
    Av1(Vec<u8>),
    /// What the vpcC box states about the colours.
    Vp9(ColorInfo),
    /// The same for VP8, whose stream knows one matrix only.
    Vp8(ColorInfo),
    /// The sequence header of MPEG-2, if the sample entry has it, and the colours that it
    /// states.
    Mpeg2(Vec<u8>, ColorInfo),
    /// Pictures that are coded one by one.
    Single(images::Coding),
    /// The start of the file, up to the first picture.
    Gif(Vec<u8>),
    /// The signature of an animation in PNG, and the chunks that count for all of its pictures.
    Apng(Vec<u8>),
    /// The size of an animation in WebP.
    Webp(usize, usize),
    Ffv1(Ffv1Config),
    /// Pictures without compression, and those whose blocks stand for themselves.
    Plain(plain_pictures::Coding),
    /// What the file states about the colours. H.261 knows one matrix and two sizes.
    H261(ColorInfo),
    /// The three headers of Theora, and what the file states about the colours.
    Theora([Vec<u8>; 3], ColorInfo),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ffv1Config {
    pub width: usize,
    pub height: usize,
    /// The configuration record, which streams of the versions 0 and 1 don't have.
    pub record: Vec<u8>,
    /// What the file states about the colours. The stream says nothing about them but whether
    /// they are R, G and B.
    pub color: ColorInfo,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HevcConfig {
    /// The parameter sets and the other NAL units of the hvcC box.
    pub units: Vec<Vec<u8>>,
    pub nal_length_size: usize,
}

impl Config {
    pub fn codec_name(&self) -> &'static str {
        match self {
            Config::H264(_) => "h264",
            Config::Hevc(_) => "hevc",
            Config::Av1(_) => "av1",
            Config::Vp9(_) => "vp9",
            Config::Vp8(_) => "vp8",
            Config::Mpeg2(..) => "mpeg2video",
            Config::Single(images::Coding::Jpeg(..)) => "mjpeg",
            Config::Single(images::Coding::Png(_)) => "png",
            Config::Single(images::Coding::Webp(_)) | Config::Webp(..) => "webp",
            Config::Single(images::Coding::Jpeg2000(_)) => "jpeg2000",
            Config::Single(images::Coding::Other(format, ..)) => format.names().0,
            Config::Gif(_) => "gif",
            Config::Apng(_) => "apng",
            Config::Ffv1(_) => "ffv1",
            Config::Plain(coding) => coding.codec_name(),
            Config::H261(_) => "h261",
            Config::Theora(..) => "theora",
        }
    }

    pub fn backend_id(&self) -> &'static str {
        match self {
            Config::H264(_) => h264::capabilities().backend_id,
            Config::Hevc(_) => "omva-cpu-hevc",
            Config::Av1(_) => "omva-cpu-av1",
            Config::Vp9(_) => "omva-cpu-vp9",
            Config::Vp8(_) => "omva-cpu-vp8",
            Config::Mpeg2(..) => "omva-cpu-mpeg2",
            Config::Single(images::Coding::Jpeg(..)) => "omva-cpu-jpeg",
            Config::Single(images::Coding::Png(_)) => "omva-cpu-png",
            Config::Single(images::Coding::Webp(_)) | Config::Webp(..) => "omva-cpu-webp",
            Config::Single(images::Coding::Jpeg2000(_)) => "omva-cpu-jpeg2000",
            Config::Single(images::Coding::Other(..)) => "omva-cpu-image",
            Config::Gif(_) => "omva-cpu-gif",
            Config::Apng(_) => "omva-cpu-apng",
            Config::Ffv1(_) => "omva-cpu-ffv1",
            Config::Plain(_) => "omva-cpu-plain",
            Config::H261(_) => "omva-cpu-h261",
            Config::Theora(..) => "omva-cpu-theora",
        }
    }

    /// What the parameter sets state about the pictures. `None` if they do not agree, or
    /// if the samples alone have them.
    /// Refuses what [`decode_each`] and [`decode_last`] cannot return.
    pub fn stated(&self) -> R<Option<Stated>> {
        let config = match self {
            Config::H264(config) => return h264::stated(config),
            Config::Hevc(config) => config,
            Config::Av1(units) => return Ok(av1::stated(units)?.map(|(stated, _)| stated)),
            Config::Vp9(_) | Config::Vp8(_) | Config::Single(_) => return Ok(None),
            Config::Mpeg2(headers, color) => return mpeg2_stated(headers, color),
            Config::Gif(header) => return Ok(Some(rgb(gif::Decoder::new(header)?.size()))),
            Config::Apng(header) => return Ok(Some(rgb(png::animated::Decoder::new(header)?.size()))),
            Config::Webp(width, height) => return Ok(Some(rgb((*width, *height)))),
            Config::Ffv1(config) if config.record.is_empty() => return Ok(None),
            Config::Ffv1(config) => return config.stated(&[]).map(Some),
            Config::Plain(coding) => return Ok(Some(coding.stated())),
            // Only the pictures say which size they have.
            Config::H261(_) => return Ok(None),
            Config::Theora(headers, color) => return theora_stated(&theora(headers)?.1, color).map(Some),
        };
        let mut stated = Vec::new();
        for set in config.sets()? {
            accept(set.is_fields)?;
            stated.push(Stated { width: set.width, height: set.height, color: set.color, sample_aspect: set.sample_aspect });
        }
        // Without a set here, the samples have them.
        Ok(stated.first().copied().filter(|first| stated.iter().all(|other| other == first)))
    }

    /// The same for a key picture of another codec than H.264 and HEVC.
    pub fn stated_by(&self, sample: &[u8]) -> R<Option<Stated>> {
        match self {
            Config::Av1(_) => Ok(av1::stated(&sized(sample)?)?.map(|(stated, _)| stated)),
            Config::Vp9(color) => Ok(vp9::stated(sample)?.map(|(stated, _)| Stated { color: completed(stated.color, color), ..stated })),
            Config::Vp8(color) => Ok(vp8::key_size(sample).map(|(width, height)| {
                Stated { width, height, color: completed(VP8_COLOR, color), sample_aspect: None }
            })),
            Config::Mpeg2(_, color) => mpeg2_stated(sample, color),
            Config::Single(coding) => coding.stated(sample).map(Some),
            Config::H261(color) => {
                let is_large = sample.get(3).is_some_and(|byte| byte >> 3 & 1 == 1);
                let (width, height) = if is_large { (352, 288) } else { (176, 144) };
                Ok(Some(Stated { width, height, color: completed(VP8_COLOR, color), sample_aspect: H261_PIXEL }))
            }
            // The shape of the pixels lies in front of each part of a picture.
            Config::Ffv1(config) => {
                let frame = ffv1::Decoder::new(config.width, config.height, &config.record)?.decode(sample)?;
                Ok(Some(Stated { sample_aspect: shape(frame.sar), ..config.stated(sample)? }))
            }
            _ => self.stated(),
        }
    }
}

fn rgb((width, height): (usize, usize)) -> Stated {
    Stated { width: width as u32, height: height as u32, color: images::RGB, sample_aspect: None }
}

impl Ffv1Config {
    fn stated(&self, packet: &[u8]) -> R<Stated> {
        let format = ffv1::format_of(self.width, self.height, &self.record, packet)?;
        Ok(Stated { color: self.color(&format), ..rgb((self.width, self.height)) })
    }

    fn color(&self, format: &ffv1::Format) -> ColorInfo {
        if format.rgb {
            return completed(images::RGB, &self.color);
        }
        // A file has no way to say that nobody knows the range. Gray pictures without any
        // statement have all values: ffmpeg, which writes nearly all FFV1, makes them so.
        let says_nothing = self.color == ColorInfo::default();
        ColorInfo { full_range: self.color.full_range || says_nothing && !format.chroma, ..self.color }
    }
}

/// The picture is 4:3 (Rec. ITU-T H.261 §3.1).
const H261_PIXEL: Option<(u16, u16)> = Some((12, 11));

/// A decoder of Theora, and what its first header says.
fn theora([id, comments, setup]: &[Vec<u8>; 3]) -> R<(theora_full::Decoder, theora_full::Info)> {
    let decoder = theora_full::Decoder::new(id, comments, setup)?;
    let info = *decoder.info();
    // Between two samples of colour there is no place for the edge of a picture.
    let (x, y) = (info.pic_x, info.pic_y + info.pic_height);
    if x % 2 > 0 && info.pf != 3 || y % 2 > 0 && info.pf == 0 {
        return Err(unsupported("unsupported_format", "the visible part of the Theora pictures begins between two samples of colour"));
    }
    Ok((decoder, info))
}

fn theora_stated(info: &theora_full::Info, file: &ColorInfo) -> R<Stated> {
    let side = |size: usize| u32::try_from(size).map_err(|_| unsupported("unsupported_format", "a size of Theora that does not fit into its field"));
    Ok(Stated { width: side(info.pic_width)?, height: side(info.pic_height)?, color: theora_color(info, file), sample_aspect: shape(info.aspect) })
}

/// Its two colour spaces differ in the primaries alone, and the matrix of both is that of
/// BT.601. 4 and 5 are the numbers of H.273 for them.
fn theora_color(info: &theora_full::Info, file: &ColorInfo) -> ColorInfo {
    let space = match info.color_space {
        1 => Some(4),
        2 => Some(5),
        _ => None,
    };
    let stream = ColorInfo { colour_primaries: space, transfer_characteristics: space.map(|_| 6), matrix_coefficients: space.map(|_| 6), ..ColorInfo::default() };
    completed(stream, file)
}

/// Its only colour space is that of BT.601 (RFC 6386 §9.2).
pub(crate) const VP8_COLOR: ColorInfo = ColorInfo {
    colour_primaries: None,
    transfer_characteristics: None,
    matrix_coefficients: Some(6),
    full_range: false,
    chroma_location: None,
};

/// The colours that a stream states, and those of the file where it says nothing.
fn completed(stream: ColorInfo, file: &ColorInfo) -> ColorInfo {
    ColorInfo {
        colour_primaries: stream.colour_primaries.or(file.colour_primaries),
        transfer_characteristics: stream.transfer_characteristics.or(file.transfer_characteristics),
        matrix_coefficients: stream.matrix_coefficients.or(file.matrix_coefficients),
        ..stream
    }
}

/// If neither the stream nor the file states them, the colours of MPEG-2 are those of BT.709
/// (Rec. ITU-T H.262 §6.3.6).
fn mpeg2_color(stream: ColorInfo, file: &ColorInfo) -> ColorInfo {
    let color = completed(stream, file);
    ColorInfo {
        colour_primaries: color.colour_primaries.or(Some(1)),
        transfer_characteristics: color.transfer_characteristics.or(Some(1)),
        matrix_coefficients: color.matrix_coefficients.or(Some(1)),
        ..color
    }
}

fn mpeg2_stated(data: &[u8], file: &ColorInfo) -> R<Option<Stated>> {
    Ok(mpeg2::stated(data)?.map(|(stated, _)| Stated { color: mpeg2_color(stated.color, file), ..stated }))
}

/// The OBUs of a sample of AV1, each with its size. The last one may do without it
/// there (AV1 in ISO BMFF, §2.4), which the decoder does not take.
pub(crate) fn sized(sample: &[u8]) -> R<Cow<'_, [u8]>> {
    let mut at = 0;
    while at < sample.len() {
        let obu = av1::Head::read(&sample[at..], sample.len() - at)?;
        if !obu.has_size {
            let mut whole = sample[..at].to_vec();
            whole.push(sample[at] | 2);
            whole.extend_from_slice(&sample[at + 1..at + obu.payload]);
            let mut size = obu.size;
            while size > 127 {
                whole.push(size as u8 | 128);
                size >>= 7;
            }
            whole.push(size as u8);
            whole.extend_from_slice(&sample[at + obu.payload..]);
            return Ok(Cow::Owned(whole));
        }
        at += obu.payload + obu.size;
    }
    Ok(Cow::Borrowed(sample))
}

impl HevcConfig {
    /// The sequence parameter sets of the base layer.
    fn sets(&self) -> R<Vec<hevc::Stated>> {
        let sets = self.units.iter().filter(|unit| is_sequence_set(unit));
        sets.filter_map(|unit| hevc::stated(unit).transpose()).collect()
    }

    /// How many layers in time the pictures have. A picture of the highest one to which no
    /// other one of it refers can be left out.
    pub fn temporal_layers(&self) -> R<u32> {
        Ok(self.sets()?.iter().map(|set| set.temporal_layers).max().unwrap_or(u32::MAX))
    }
}

/// The NAL units of an access unit of HEVC.
pub(crate) fn split(data: &[u8], nal_length_size: usize) -> R<Vec<&[u8]>> {
    let (mut units, mut rest) = (Vec::new(), data);
    while !rest.is_empty() {
        let short = || corrupt("truncated", "a NAL unit does not end within its access unit");
        let (length, behind) = rest.split_at_checked(nal_length_size).ok_or_else(short)?;
        let length = length.iter().fold(0, |length, &byte| length << 8 | byte as usize);
        let (unit, behind) = behind.split_at_checked(length).ok_or_else(short)?;
        units.push(unit);
        rest = behind;
    }
    Ok(units)
}

/// Whether a NAL unit of HEVC is a sequence parameter set of the base layer.
pub(crate) fn is_sequence_set(unit: &[u8]) -> bool {
    matches!(unit, [first, second, ..] if first >> 1 & 63 == 33 && first & 1 == 0 && second >> 3 == 0)
}

fn accept(is_fields: bool) -> R<()> {
    match is_fields {
        true => Err(unsupported("interlaced_not_supported", "the HEVC stream has fields instead of whole pictures")),
        false => Ok(()),
    }
}

/// For how many samples of luma there is one of each colour, across and down.
fn places_of(format: u32) -> (u32, u32) {
    match format {
        2 => (2, 1),
        3 => (1, 1),
        4 => (1, 2),
        // Those without colours get neutral ones.
        _ => (2, 2),
    }
}

/// BT.709 (Rec. ITU-R BT.709-6, 3.2) in 65536ths. Their sum is 1, so white stays white.
fn mixed(r: u32, g: u32, b: u32) -> u32 {
    (13933 * r + 46871 * g + 4732 * b + (1 << 15)) >> 16
}

/// The luma of a whole picture with 8 bits, row by row without gaps.
pub fn luma_of(frame: &DecodedFrame) -> R<Vec<u8>> {
    if frame.alpha.is_some() {
        return Err(images::transparent());
    }
    let width = frame.width as usize;
    let rows = |plane: &h264::Plane| -> Vec<u8> {
        plane.data.chunks(plane.stride as usize).take(frame.height as usize).flat_map(|row| &row[..width]).copied().collect()
    };
    if frame.places != (1, 1) || frame.color.matrix_coefficients != Some(0) {
        return Ok(rows(&frame.planes[0]));
    }
    let [green, blue, red] = frame.planes.each_ref().map(rows);
    Ok(green.iter().zip(blue).zip(red).map(|((&g, b), r)| mixed(r as u32, g as u32, b as u32) as u8).collect())
}

/// The luma of a picture whose planes are G, B and R, with the same bits and range. `None` if
/// the first plane is the luma.
fn luma_of_rgb<T: Sample>(picture: &hevc::Frame<T>) -> R<Option<Vec<T>>> {
    if picture.chroma_format != 3 || picture.color.matrix_coefficients != Some(0) {
        return Ok(None);
    }
    let [green, blue, red] = &picture.planes[..] else {
        return Err(io_err("backend_failure", "a picture without all of its samples"));
    };
    if picture.depths[0] != picture.depths[1] {
        return Err(unsupported("unsupported_bit_depth", "G has another number of bits than B and R"));
    }
    let luma = |((&g, &b), &r): ((&T, &T), &T)| T::of(mixed(r.into(), g.into(), b.into()));
    Ok(Some(green.iter().zip(blue).zip(red).map(luma).collect()))
}

fn not_shown(number: u32) -> PErr {
    let message = "cannot be shown: it refers to pictures in front of the first key frame, or the stream hides it";
    unsupported("unsupported_format", &format!("the picture of the access unit {number} {message}"))
}

/// A sample with `depth` bits in 8 bits, rounded to the nearest value.
fn in_eight_bits(value: u16, depth: u32) -> u8 {
    match depth {
        8 => value as u8,
        _ => ((value as u32 + (1 << (depth - 9))) >> (depth - 8)).min(255) as u8,
    }
}

/// The same for a sample that uses all of its values, where 1 is the largest one and not a
/// power of two (H.273, equations for VideoFullRangeFlag 1). `is_chroma`: 0 is in the middle.
fn in_all_of_eight_bits(value: u16, depth: u32, is_chroma: bool) -> u8 {
    let (value, most) = (i64::from(value), (1i64 << depth) - 1);
    let (middle, middle_of_eight) = if is_chroma { (1i64 << (depth - 1), 128) } else { (0, 0) };
    // Halves upwards, also below the middle.
    ((2 * (value - middle) * 255 + most).div_euclid(2 * most) + middle_of_eight).clamp(0, 255) as u8
}

/// The form that the other programs work with: 8 bits. Pictures without colours get
/// neutral ones.
fn frame(picture: Picture, number: u32, pts: i64) -> DecodedFrame {
    match picture {
        Picture::Bytes(picture) => in_bytes(picture, number, pts),
        Picture::Words(picture) => in_bytes(picture, number, pts),
    }
}

fn in_bytes<T: Sample>(mut frame: hevc::Frame<T>, number: u32, pts: i64) -> DecodedFrame {
    let places = places_of(frame.chroma_format);
    let width = frame.width.div_ceil(places.0);
    let gray = || Plane { data: vec![128; width as usize * frame.height.div_ceil(places.1) as usize], stride: width };
    let mut plane = |index: usize| {
        let depth = frame.depths[(index > 0) as usize];
        let stride = if index > 0 { width } else { frame.width };
        let samples = std::mem::take(frame.planes.get_mut(index)?);
        let is_chroma = index > 0 && frame.color.matrix_coefficients != Some(0);
        let data = match frame.color.full_range && depth > 8 {
            true => T::bytes(samples, |value| in_all_of_eight_bits(value, depth, is_chroma)),
            false => T::bytes(samples, |value| in_eight_bits(value, depth)),
        };
        Some(Plane { data, stride })
    };
    let planes = [0, 1, 2].map(|index| plane(index).unwrap_or_else(gray));
    let alpha = frame.planes.pop().filter(|_| frame.planes.len() == 3);
    DecodedFrame {
        source_index: number,
        pts,
        random_access: frame.random_access,
        width: frame.width,
        height: frame.height,
        planes,
        alpha: alpha.map(|samples| T::bytes(samples, |value| in_all_of_eight_bits(value, frame.depths[0], false))),
        places,
        color: frame.color,
        sample_aspect: frame.sample_aspect,
        is_interlaced: frame.is_interlaced,
    }
}

/// A picture with its samples as the stream has them. With 8 bits they can still be words.
type Picture = hevc::NativeFrame;

trait Sample: Copy + Into<u32> {
    fn of(value: u32) -> Self;
    /// `change` has to leave values of 8 bits as they are.
    fn bytes(samples: Vec<Self>, change: impl Fn(u16) -> u8) -> Vec<u8>;
    fn with_depth(samples: &[Self], depth: u32) -> Samples<'_>;
}

impl Sample for u8 {
    fn of(value: u32) -> Self {
        value as u8
    }

    fn bytes(samples: Vec<Self>, _: impl Fn(u16) -> u8) -> Vec<u8> {
        samples
    }

    fn with_depth(samples: &[Self], _: u32) -> Samples<'_> {
        Samples::Eight(samples)
    }
}

impl Sample for u16 {
    fn of(value: u32) -> Self {
        value as u16
    }

    fn bytes(samples: Vec<Self>, change: impl Fn(u16) -> u8) -> Vec<u8> {
        samples.into_iter().map(change).collect()
    }

    fn with_depth(samples: &[Self], depth: u32) -> Samples<'_> {
        Samples::More(samples, depth)
    }
}

fn of_av1<T: Clone>(frame: Arc<av1::Frame<T>>, number: u32) -> hevc::Frame<T> {
    let frame = Arc::unwrap_or_clone(frame);
    hevc::Frame {
        source_index: number,
        random_access: frame.random_access,
        width: frame.width,
        height: frame.height,
        depths: [frame.depth; 2],
        chroma_format: chroma_format(frame.planes.len() > 1, frame.subsampling),
        planes: frame.planes,
        color: frame.color,
        sample_aspect: None,
        is_interlaced: false,
    }
}

fn of_vp9<T: Clone>(frame: Arc<vp9::Frame<T>>, number: u32, color: &ColorInfo) -> hevc::Frame<T> {
    let frame = Arc::unwrap_or_clone(frame);
    hevc::Frame {
        source_index: number,
        random_access: frame.random_access,
        width: frame.width,
        height: frame.height,
        depths: [frame.depth; 2],
        chroma_format: chroma_format(true, frame.subsampling),
        color: completed(vp9::color(frame.color_space, frame.full_range), color),
        planes: frame.planes,
        sample_aspect: None,
        is_interlaced: false,
    }
}

fn of_h264(frame: h264::high::DecodedFrame, number: u32) -> Picture {
    let [luma, blue, red] = frame.planes;
    let depth = luma.bit_depth;
    let depths = [depth, if blue.data.is_empty() { depth } else { blue.bit_depth }];
    Picture::Words(hevc::Frame {
        source_index: number,
        random_access: frame.random_access,
        width: frame.width,
        height: frame.height,
        depths,
        chroma_format: frame.chroma_format_idc,
        planes: [luma, blue, red].into_iter().map(|plane| plane.data).filter(|data| !data.is_empty()).collect(),
        color: frame.color,
        sample_aspect: frame.sample_aspect,
        is_interlaced: frame.is_interlaced,
    })
}

/// A stream of a codec whose decoder takes whole samples, one after the other. A sample of AV1
/// and VP9 has one picture that is shown, and in front of it those that are not.
struct Serial {
    decoder: SerialDecoder,
    next: u32,
    /// What the last sample of VP8 showed. It stays on the screen if the next one has only a
    /// picture for others to refer to, which VP8 puts into a sample of its own.
    last: Option<Arc<Picture>>,
}

// There is one of them for each thread.
#[allow(clippy::large_enum_variant)]
enum SerialDecoder {
    Av1(av1::Decoder),
    Vp9(vp9::Decoder, ColorInfo),
    Vp8(vp8::Decoder, ColorInfo),
    Mpeg2(mpeg2::Decoder, ColorInfo),
    Single(images::Coding),
    Gif(gif::Decoder),
    Apng(png::animated::Decoder),
    Webp(webp::Decoder),
    Ffv1(ffv1::Decoder, Ffv1Config),
    Plain(plain_pictures::Coding),
    H261(h261::Decoder, ColorInfo),
    Theora(Box<theora_full::Decoder>, theora_full::Info, ColorInfo),
}

/// How many times a picture has fewer places with colours: the number of H.264 and HEVC.
fn chroma_format(has_colors: bool, subsampling: (u32, u32)) -> u32 {
    match subsampling {
        _ if !has_colors => 0,
        (1, 1) => 1,
        (1, 0) => 2,
        (0, 0) => 3,
        // 4:4:0, which those have no number for.
        _ => 4,
    }
}

impl Serial {
    /// `None` if the codec is another one.
    fn new(config: &Config) -> R<Option<Serial>> {
        let decoder = match config {
            Config::Av1(units) => {
                let mut decoder = av1::Decoder::new(true);
                if !units.is_empty() && !decoder.decode(units)?.is_empty() {
                    return Err(corrupt("invalid_header", "the av1C box has a picture"));
                }
                SerialDecoder::Av1(decoder)
            }
            Config::Vp9(color) => SerialDecoder::Vp9(vp9::Decoder::new(), *color),
            Config::Vp8(color) => SerialDecoder::Vp8(vp8::Decoder::new(), *color),
            Config::Mpeg2(headers, color) => {
                let mut decoder = mpeg2::Decoder::new();
                if decoder.decode(headers)?.is_some() {
                    return Err(corrupt("invalid_header", "the sample entry has a picture"));
                }
                SerialDecoder::Mpeg2(decoder, *color)
            }
            Config::Single(coding) => SerialDecoder::Single(*coding),
            Config::Gif(header) => SerialDecoder::Gif(gif::Decoder::new(header)?),
            Config::Apng(header) => SerialDecoder::Apng(png::animated::Decoder::new(header)?),
            // The colour behind an animation is a hint that browsers don't take (RFC 9649
            // §2.7.1.1). What no picture covers is transparent.
            Config::Webp(width, height) => SerialDecoder::Webp(webp::Decoder::new(*width, *height, [0; 4])?),
            Config::Ffv1(config) => {
                SerialDecoder::Ffv1(ffv1::Decoder::new(config.width, config.height, &config.record)?, config.clone())
            }
            Config::Plain(coding) => SerialDecoder::Plain(coding.clone()),
            Config::H261(color) => SerialDecoder::H261(h261::Decoder::default(), *color),
            Config::Theora(headers, color) => {
                let (decoder, info) = theora(headers)?;
                SerialDecoder::Theora(Box::new(decoder), info, *color)
            }
            Config::H264(_) | Config::Hevc(_) => return Ok(None),
        };
        Ok(Some(Serial { decoder, next: 0, last: None }))
    }

    /// The number of the sample, and the picture that it shows. If it shows several, which
    /// are the same one in several sizes, the last one is meant.
    fn decode(&mut self, unit: &AccessUnitIn) -> R<(u32, Option<Arc<Picture>>)> {
        let number = self.next;
        self.next += 1;
        let picture = match &mut self.decoder {
            SerialDecoder::Av1(decoder) => decoder.decode_native(&sized(&unit.data)?)?.pop().map(|frame| match frame {
                av1::NativeFrame::Bytes(frame) => Picture::Bytes(of_av1(frame, number)),
                av1::NativeFrame::Words(frame) => Picture::Words(of_av1(frame, number)),
            }),
            SerialDecoder::Vp9(decoder, color) => decoder.decode_native(&unit.data)?.pop().map(|frame| match frame {
                vp9::NativeFrame::Byte(frame) => Picture::Bytes(of_vp9(frame, number, color)),
                vp9::NativeFrame::Wide(frame) => Picture::Words(of_vp9(frame, number, color)),
            }),
            SerialDecoder::Vp8(decoder, color) => decoder.decode(&unit.data)?.map(|frame| Picture::Bytes(hevc::Frame {
                source_index: number,
                random_access: frame.random_access,
                width: frame.width as u32,
                height: frame.height as u32,
                depths: [8; 2],
                chroma_format: 1,
                color: completed(VP8_COLOR, color),
                planes: frame.planes.into(),
                sample_aspect: None,
                is_interlaced: false,
            })),
            SerialDecoder::Mpeg2(decoder, color) => decoder.decode(&unit.data)?.map(|frame| Picture::Bytes(hevc::Frame {
                source_index: number,
                random_access: frame.random_access,
                width: frame.width as u32,
                height: frame.height as u32,
                depths: [8; 2],
                chroma_format: frame.chroma as u32,
                color: mpeg2_color(frame.color, color),
                planes: frame.cropped().into(),
                sample_aspect: frame.sample_aspect,
                is_interlaced: !frame.progressive,
            })),
            SerialDecoder::Single(coding) => Some(Picture::Words(coding.decode(number, &unit.data)?)),
            SerialDecoder::Gif(decoder) => {
                let size = decoder.size();
                Some(of_rgba(number, size, 8, images::planes_of(decoder.decode(&unit.data)?)))
            }
            SerialDecoder::Apng(decoder) => {
                let (size, depth) = (decoder.size(), decoder.depth());
                Some(of_rgba(number, size, depth as u32, images::planes_of_png(&decoder.decode(&unit.data)?.pixels, depth)))
            }
            SerialDecoder::Webp(decoder) => {
                let size = decoder.size();
                Some(of_rgba(number, size, 8, images::planes_of(decoder.decode(&unit.data)?)))
            }
            SerialDecoder::Ffv1(decoder, config) => Some(of_ffv1(number, decoder.decode(&unit.data)?, config)?),
            SerialDecoder::Plain(coding) => Some(coding.decode(number, &unit.data)?),
            SerialDecoder::H261(decoder, color) => Some(of_h261(number, decoder.decode(&unit.data)?, color)?),
            SerialDecoder::Theora(decoder, info, color) => Some(of_theora(number, &decoder.decode(&unit.data)?, info, color)?),
        };
        let picture = picture.map(Arc::new);
        if matches!(self.decoder, SerialDecoder::Vp8(..)) {
            self.last = picture.or(self.last.take());
            return Ok((number, self.last.clone()));
        }
        Ok((number, picture))
    }
}

fn of_h261(number: u32, picture: h261::Picture, color: &ColorInfo) -> R<Picture> {
    if picture.still {
        return Err(unsupported("unsupported_element", "still images of H.261 (Annex D), whose four parts make one picture"));
    }
    let (width, height) = if picture.cif { (352, 288) } else { (176, 144) };
    let (luma, chroma) = picture.pixels.split_at(width * height);
    let (blue, red) = chroma.split_at(chroma.len() / 2);
    Ok(Picture::Bytes(hevc::Frame {
        source_index: number,
        random_access: number == 0,
        width: width as u32,
        height: height as u32,
        depths: [8; 2],
        chroma_format: 1,
        planes: vec![luma.to_vec(), blue.to_vec(), red.to_vec()],
        color: completed(VP8_COLOR, color),
        sample_aspect: H261_PIXEL,
        is_interlaced: false,
    }))
}

fn of_theora(number: u32, picture: &theora_full::Picture, info: &theora_full::Info, color: &ColorInfo) -> R<Picture> {
    let plane = |index: usize| R::Ok(picture.rows(index, true)?.flatten().copied().collect::<Vec<u8>>());
    let stated = theora_stated(info, color)?;
    Ok(Picture::Bytes(hevc::Frame {
        source_index: number,
        random_access: picture.key,
        width: stated.width,
        height: stated.height,
        depths: [8; 2],
        chroma_format: [1, 0, 2, 3][info.pf as usize & 3],
        planes: vec![plane(0)?, plane(1)?, plane(2)?],
        color: stated.color,
        sample_aspect: stated.sample_aspect,
        is_interlaced: false,
    }))
}

fn of_rgba(number: u32, size: (usize, usize), depth: u32, planes: Vec<Vec<u16>>) -> Picture {
    Picture::Words(hevc::Frame {
        source_index: number,
        random_access: number == 0,
        width: size.0 as u32,
        height: size.1 as u32,
        depths: [depth; 2],
        chroma_format: 3,
        planes,
        color: images::RGB,
        sample_aspect: None,
        is_interlaced: false,
    })
}

fn shape([across, down]: [u32; 2]) -> Option<(u16, u16)> {
    u16::try_from(across).ok().zip(u16::try_from(down).ok()).filter(|shape| shape.0 > 0 && shape.1 > 0)
}

fn of_ffv1(number: u32, frame: ffv1::Frame, config: &Ffv1Config) -> R<Picture> {
    let format = frame.format;
    if format.chroma && format.hsub.max(format.vsub) > 1 {
        let message = format!("FFV1 with 1 sample of colour for {}x{} samples of luma", 1 << format.hsub, 1 << format.vsub);
        return Err(unsupported("unsupported_chroma_format", &message));
    }
    if format.depth < 8 {
        return Err(unsupported("unsupported_bit_depth", &format!("FFV1 with {} bits for each sample", format.depth)));
    }
    let mut planes = frame.planes;
    if format.rgb {
        planes[..3].rotate_left(1);
    }
    let chroma_format = match format.alpha && !format.chroma {
        // The plane behind luma says how opaque the picture is.
        true => {
            let gray = vec![1 << (format.depth - 1); planes[0].len()];
            planes.splice(1..1, [gray.clone(), gray]);
            3
        }
        false => chroma_format(format.chroma, (format.hsub as u32, format.vsub as u32)),
    };
    let most = ((1u32 << format.depth) - 1) as u16;
    if format.alpha && planes[3].iter().all(|&value| value == most) {
        planes.pop();
    }
    Ok(Picture::Words(hevc::Frame {
        source_index: number,
        random_access: frame.keyframe,
        width: format.width as u32,
        height: format.height as u32,
        depths: [format.depth as u32; 2],
        chroma_format,
        planes,
        color: config.color(&format),
        sample_aspect: shape(frame.sar),
        is_interlaced: matches!(frame.picture_structure, 1 | 2),
    }))
}

/// A HEVC stream whose headers are read in decoding order.
struct Hevc {
    decoder: hevc::Decoder,
    nal_length_size: usize,
    next: u32,
}

impl Hevc {
    fn new(config: &HevcConfig) -> R<Hevc> {
        let mut decoder = hevc::Decoder::new();
        let units: Vec<&[u8]> = config.units.iter().map(|unit| &unit[..]).collect();
        if decoder.prepare(&units)?.is_some() {
            return Err(corrupt("invalid_header", "the hvcC box has a picture"));
        }
        Ok(Hevc { decoder, nal_length_size: config.nal_length_size, next: 0 })
    }

    /// The number of the access unit, and its picture if the stream shows one.
    fn prepare(&mut self, unit: &AccessUnitIn) -> R<(u32, Option<hevc::Task>)> {
        let number = self.next;
        self.next += 1;
        let task = self.decoder.prepare(&split(&unit.data, self.nal_length_size)?)?;
        if let Some(task) = &task {
            accept(task.is_field())?;
        }
        Ok((number, task))
    }
}

/// A stream whose headers are read in decoding order, while any thread decodes its pictures.
// There is one of them for each thread.
#[allow(clippy::large_enum_variant)]
enum Ahead<'a> {
    Hevc(Hevc),
    /// H.264 with more than 8 bits or other colours than 4:2:0, and the number of the next
    /// access unit.
    High(h264::high::Pictures<'a>, u32),
}

enum AheadTask {
    Hevc(Box<hevc::Task>),
    High(h264::high::PictureTask),
}

impl<'a> Ahead<'a> {
    /// `None` for other codecs, and for H.264 that the decoder for bytes takes.
    fn new(config: &'a Config, timescale: u32) -> R<Option<Self>> {
        Ok(match config {
            Config::Hevc(config) => Some(Ahead::Hevc(Hevc::new(config)?)),
            Config::H264(config) if h264::needs_high(config)? => Some(Ahead::High(h264::high::Pictures::new(config, timescale)?, 0)),
            _ => None,
        })
    }

    /// The number of the access unit, and its picture if the stream has one that can be decoded.
    /// For the rest see [`LumaSequence::prepare`].
    fn prepare(&mut self, unit: &AccessUnitIn, is_needed: bool, is_shared: bool) -> R<(u32, Option<AheadTask>)> {
        match self {
            Ahead::Hevc(stream) => stream.prepare(unit).map(|(number, task)| (number, task.map(|task| AheadTask::Hevc(Box::new(task))))),
            Ahead::High(stream, next) => {
                *next += 1;
                Ok((*next - 1, Some(AheadTask::High(stream.prepare(unit, is_needed, is_shared)?))))
            }
        }
    }
}

impl AheadTask {
    fn is_shown(&self) -> bool {
        match self {
            AheadTask::Hevc(task) => task.is_shown(),
            AheadTask::High(_) => true,
        }
    }

    /// The picture of the access unit `number`, if it is wanted. The pictures behind it may need
    /// it in any case.
    fn run(self, number: u32, is_wanted: bool, helpers: &Helpers) -> R<Option<Picture>> {
        match self {
            AheadTask::Hevc(task) => {
                let decoded = task.run(helpers)?;
                is_wanted.then(|| decoded.native()).transpose()
            }
            AheadTask::High(task) => {
                let frame = task.run()?;
                Ok(is_wanted.then(|| of_h264(frame, number)))
            }
        }
    }
}

/// The frame of the last access unit alone. They are taken one after the other, so that
/// the memory does not grow with their number.
pub fn decode_last(config: &Config, units: impl IntoIterator<Item = R<AccessUnitIn>>, timescale: u32) -> R<(String, DecodedFrame)> {
    let Some(mut stream) = Ahead::new(config, timescale)? else {
        return match config {
            Config::H264(config) => h264::decode_last("h264", config, units, timescale, None),
            _ => decode_last_serial(config, units),
        };
    };
    let helpers = Helpers::new(parallel::processors() - 1);
    let (mut units, mut last) = (units.into_iter().peekable(), None);
    let job = |(number, pts, is_last, task): (u32, i64, bool, AheadTask)| {
        R::Ok(task.run(number, is_last, &helpers)?.map(|picture| frame(picture, number, pts)))
    };
    parallel::in_order(&helpers, job, |frame| R::map(frame, |frame| last = frame), |push, is_shared| {
        while let Some(unit) = units.next() {
            let (unit, is_last) = (unit?, units.peek().is_none());
            match stream.prepare(&unit, true, is_shared() && !is_last)? {
                (number, Some(task)) if !is_last || task.is_shown() => push((number, unit.pts, is_last, task), 0)?,
                (number, _) if is_last => return Err(not_shown(number)),
                _ => {}
            }
        }
        Ok(())
    })?;
    let last = last.ok_or_else(|| io_err("backend_failure", "the request has no last access unit"))?;
    Ok((config.backend_id().to_string(), last))
}

fn decode_last_serial(config: &Config, units: impl IntoIterator<Item = R<AccessUnitIn>>) -> R<(String, DecodedFrame)> {
    let mut stream = Serial::new(config)?.ok_or_else(|| io_err("backend_failure", "the codec has no decoder"))?;
    let mut last = None;
    for unit in units {
        let unit = unit?;
        last = Some((stream.decode(&unit)?, unit.pts));
    }
    let ((number, picture), pts) = last.ok_or_else(|| io_err("backend_failure", "the request has no last access unit"))?;
    let picture = picture.ok_or_else(|| not_shown(number))?;
    Ok((config.backend_id().to_string(), frame(Arc::unwrap_or_clone(picture), number, pts)))
}

/// The frames of all access units. Any thread hands a frame to `finish`, and this one
/// hands the results to `sink`, in decoding order. Whoever gives an access unit a
/// negative time does not want to see its picture.
pub(crate) fn decode_each<T: Send>(
    config: &Config,
    units: impl Iterator<Item = R<AccessUnitIn>>,
    timescale: u32,
    helpers: &Helpers,
    finish: impl Fn(DecodedFrame) -> R<T> + Sync,
    sink: impl FnMut(T) -> R<()>,
) -> R<()> {
    decode_pictures(config, units, timescale, helpers, |picture, number, pts| finish(frame(picture, number, pts)), &finish, sink)
}

/// The same with the samples as the stream has them, and the times.
pub(crate) fn decode_native<T: Send>(
    config: &Config,
    units: impl Iterator<Item = R<AccessUnitIn>>,
    timescale: u32,
    helpers: &Helpers,
    finish: impl Fn(Native, i64) -> R<T> + Sync,
    sink: impl FnMut(T) -> R<()>,
) -> R<()> {
    let of_bytes = |frame: DecodedFrame| {
        let pts = frame.pts;
        finish(native(frame), pts)
    };
    decode_pictures(config, units, timescale, helpers, |picture, _, pts| finish(in_words(picture), pts), of_bytes, sink)
}

/// A picture whose samples have as many bits as the stream gives them. G, B and R are in this
/// order, and a fourth plane says how opaque it is.
pub type Native = hevc::Frame<u16>;

fn in_words(picture: Picture) -> Native {
    match picture {
        Picture::Words(frame) => frame,
        Picture::Bytes(frame) => hevc::Frame {
            planes: frame.planes.iter().map(|plane| plane.iter().map(|&value| value.into()).collect()).collect(),
            source_index: frame.source_index,
            random_access: frame.random_access,
            width: frame.width,
            height: frame.height,
            depths: frame.depths,
            chroma_format: frame.chroma_format,
            color: frame.color,
            sample_aspect: frame.sample_aspect,
            is_interlaced: frame.is_interlaced,
        },
    }
}

fn native(frame: DecodedFrame) -> Native {
    let width = frame.width.div_ceil(frame.places.0);
    let plane = |plane: &Plane, width: u32, height: u32| -> Vec<u16> {
        plane.data.chunks(plane.stride as usize).take(height as usize).flat_map(|row| &row[..width as usize]).map(|&value| value.into()).collect()
    };
    let [luma, blue, red] = &frame.planes;
    let height = frame.height.div_ceil(frame.places.1);
    hevc::Frame {
        planes: vec![plane(luma, frame.width, frame.height), plane(blue, width, height), plane(red, width, height)],
        source_index: frame.source_index,
        random_access: frame.random_access,
        width: frame.width,
        height: frame.height,
        depths: [8; 2],
        chroma_format: chroma_format(true, (frame.places.0 - 1, frame.places.1 - 1)),
        color: frame.color,
        sample_aspect: frame.sample_aspect,
        is_interlaced: frame.is_interlaced,
    }
}

/// The picture that a sample shows which needs no other one.
pub(crate) fn decode_alone(config: &Config, data: Vec<u8>) -> R<Native> {
    let unit = AccessUnitIn { data, pts: 0, dts: 0 };
    if let Config::Single(coding) = config {
        return coding.decode(0, &unit.data);
    }
    let stream = Serial::new(config)?;
    let picture = stream.map(|mut stream| stream.decode(&unit)).transpose()?.and_then(|shown| shown.1);
    let picture = picture.ok_or_else(|| io_err("backend_failure", "a picture that stands alone cannot be shown"))?;
    Ok(in_words(Arc::unwrap_or_clone(picture)))
}

/// `finish` gets the pictures, and `finish_bytes` those of the decoder for H.264 that knows
/// nothing but 8 bits and 4:2:0.
fn decode_pictures<T: Send>(
    config: &Config,
    units: impl Iterator<Item = R<AccessUnitIn>>,
    timescale: u32,
    helpers: &Helpers,
    finish: impl Fn(Picture, u32, i64) -> R<T> + Sync,
    finish_bytes: impl Fn(DecodedFrame) -> R<T> + Sync,
    mut sink: impl FnMut(T) -> R<()>,
) -> R<()> {
    if let Config::Single(coding) = config {
        let job = |(number, unit): (u32, AccessUnitIn)| finish(Picture::Words(coding.decode(number, &unit.data)?), number, unit.pts);
        return parallel::in_order(helpers, job, |result| sink(result?), |push, _| {
            for (number, unit) in (0..).zip(units) {
                let unit = unit?;
                if unit.pts >= 0 {
                    let size = unit.data.len();
                    push((number, unit), size)?;
                }
            }
            Ok(())
        });
    }
    if let Some(mut stream) = Serial::new(config)? {
        let job = |(number, pts, picture): (u32, i64, Arc<Picture>)| finish(Arc::unwrap_or_clone(picture), number, pts);
        return parallel::in_order(helpers, job, |result| sink(result?), |push, _| {
            for unit in units {
                let unit = unit?;
                match stream.decode(&unit)? {
                    _ if unit.pts < 0 => {}
                    (number, Some(picture)) => push((number, unit.pts, picture), 0)?,
                    (number, None) => return Err(not_shown(number)),
                }
            }
            Ok(())
        });
    }
    let Some(mut stream) = Ahead::new(config, timescale)? else {
        return match config {
            Config::H264(config) => h264::decode_each(config, units, timescale, helpers, finish_bytes, sink),
            _ => Err(io_err("backend_failure", "the codec has no decoder")),
        };
    };
    let job = |(number, pts, task): (u32, i64, AheadTask)| {
        task.run(number, pts >= 0, helpers)?.map(|picture| finish(picture, number, pts)).transpose()
    };
    parallel::in_order(helpers, job, |result| result?.map_or(Ok(()), &mut sink), |push, is_shared| {
        for unit in units {
            let unit = unit?;
            match stream.prepare(&unit, true, is_shared())? {
                (number, Some(task)) if unit.pts < 0 || task.is_shown() => push((number, unit.pts, task), 0)?,
                (number, _) if unit.pts >= 0 => return Err(not_shown(number)),
                _ => {}
            }
        }
        Ok(())
    })
}

/// The luma samples of a picture, where the decoder has written them. The row `y`
/// begins at `y * stride`.
pub struct Luma<'a> {
    pub samples: Samples<'a>,
    pub stride: usize,
    pub width: u32,
    pub height: u32,
    pub full_range: bool,
}

pub enum Samples<'a> {
    Eight(&'a [u8]),
    /// With so many bits each.
    More(&'a [u16], u32),
}

impl Samples<'_> {
    pub fn len(&self) -> usize {
        match self {
            Samples::Eight(data) => data.len(),
            Samples::More(data, _) => data.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn depth(&self) -> u32 {
        match self {
            Samples::Eight(_) => 8,
            Samples::More(_, depth) => *depth,
        }
    }
}

/// A request in the sequential form for the luma samples alone. It gets each access unit
/// by a call, so that the caller can choose it when it has seen the pictures in front.
/// After an error it must not be used any more.
pub struct LumaSequence<'a>(Sequence<'a>);

// There is one of them for each thread.
#[allow(clippy::large_enum_variant)]
enum Sequence<'a> {
    H264(h264::LumaSequence<'a>),
    Ahead(Ahead<'a>),
    Serial(Serial),
    Single(images::Coding, u32),
}

impl<'a> LumaSequence<'a> {
    pub fn new(config: &'a Config, timescale: u32) -> R<Self> {
        if let Config::Single(coding) = config {
            return Ok(LumaSequence(Sequence::Single(*coding, 0)));
        }
        if let Some(stream) = Serial::new(config)? {
            return Ok(LumaSequence(Sequence::Serial(stream)));
        }
        if let Some(stream) = Ahead::new(config, timescale)? {
            return Ok(LumaSequence(Sequence::Ahead(stream)));
        }
        Ok(LumaSequence(match config {
            Config::H264(config) => Sequence::H264(h264::LumaSequence::new("h264", config, timescale, None)?),
            _ => return Err(io_err("backend_failure", "the codec has no decoder")),
        }))
    }

    /// Reads the headers of the next access unit. The picture can then be decoded on any thread,
    /// while this one goes on to the next. Streams of codecs other than H.264 and HEVC are decoded here already. `is_needed` says
    /// whether others refer to it, and `is_shared` whether other threads decode pictures at the
    /// same time.
    pub fn prepare(&mut self, unit: &AccessUnitIn, is_needed: bool, is_shared: bool) -> R<LumaTask> {
        Ok(LumaTask(match &mut self.0 {
            Sequence::H264(sequence) => Task::H264(sequence.prepare(unit, is_needed, is_shared)?),
            Sequence::Ahead(stream) => match stream.prepare(unit, is_needed, is_shared)? {
                (number, Some(task)) => Task::Ahead(number, task),
                (number, None) => Task::Missing(number),
            },
            Sequence::Serial(stream) => match stream.decode(unit)? {
                (_, Some(picture)) => Task::Decoded(picture),
                (number, None) => Task::Missing(number),
            },
            Sequence::Single(coding, next) => {
                *next += 1;
                Task::Single(*coding, *next - 1, unit.data.clone())
            }
        }))
    }
}

/// A picture of a [`LumaSequence`] whose headers have been read. If it is dropped
/// instead of decoded, the pictures that refer to it fail.
pub struct LumaTask(Task);

enum Task {
    H264(h264::LumaTask),
    Ahead(u32, AheadTask),
    Decoded(Arc<Picture>),
    Single(images::Coding, u32, Vec<u8>),
    /// It refers to pictures in front of the first key picture.
    Missing(u32),
}

impl LumaTask {
    /// Whether there is no picture to decode, which is an error only if the movie shows it.
    pub fn is_missing(&self) -> bool {
        matches!(self.0, Task::Missing(_))
    }

    /// The error if the movie shows the picture, although the stream does not.
    pub fn refusal(&self) -> Option<PErr> {
        match &self.0 {
            Task::H264(_) | Task::Decoded(_) | Task::Single(..) => None,
            Task::Ahead(number, task) => (!task.is_shown()).then(|| not_shown(*number)),
            Task::Missing(number) => Some(not_shown(*number)),
        }
    }

    /// Decodes the picture and passes its luma samples to `look`, without a copy of them.
    /// `is_examined` says whether the movie shows it.
    pub fn look<T>(self, is_examined: bool, helpers: &Helpers, look: impl FnOnce(&Luma) -> T) -> R<T> {
        match self.0 {
            Task::H264(task) => task.look(|luma| {
                let &h264::Luma { data, stride, width, height, full_range } = luma;
                look(&Luma { samples: Samples::Eight(data), stride, width, height, full_range })
            }),
            Task::Missing(number) => Err(not_shown(number)),
            Task::Single(coding, number, data) => {
                look_at(&Picture::Words(coding.decode(number, &data)?), look)
            }
            Task::Decoded(picture) => look_at(&picture, look),
            Task::Ahead(number, task) => {
                if is_examined && !task.is_shown() {
                    return Err(not_shown(number));
                }
                let task = match task {
                    AheadTask::Hevc(task) => task,
                    AheadTask::High(task) => return look_at(&of_h264(task.run()?, number), look),
                };
                let is_rgb = task.is_rgb();
                let decoded = task.run(helpers)?;
                if is_rgb {
                    return look_at(&decoded.native()?, look);
                }
                let hevc::Luma { data, stride, width, height, depth, full_range } = decoded.luma()?;
                let samples = match data {
                    hevc::LumaData::Bytes(data) => Samples::Eight(data),
                    hevc::LumaData::Words(data) => Samples::More(data, depth),
                };
                Ok(look(&Luma { samples, stride, width, height, full_range }))
            }
        }
    }
}

fn look_at<T>(picture: &Picture, look: impl FnOnce(&Luma) -> T) -> R<T> {
    match picture {
        Picture::Bytes(picture) => look_at_samples(picture, look),
        Picture::Words(picture) => look_at_samples(picture, look),
    }
}

fn look_at_samples<S: Sample, T>(picture: &hevc::Frame<S>, look: impl FnOnce(&Luma) -> T) -> R<T> {
    let &hevc::Frame { width, height, depths: [depth, _], ref planes, color, .. } = picture;
    if planes.len() > 3 {
        return Err(images::transparent());
    }
    let mixed = luma_of_rgb(picture)?;
    let data = mixed.as_ref().or(planes.first()).ok_or_else(|| io_err("backend_failure", "a picture without samples"))?;
    Ok(look(&Luma { samples: S::with_depth(data, depth), stride: width as usize, width, height, full_range: color.full_range }))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn samples_are_rounded_to_eight_bits() {
        assert_eq!([0, 1, 255].map(|value| in_eight_bits(value, 8)), [0, 1, 255]);
        assert_eq!([0, 1, 2, 64, 940, 1021, 1022, 1023].map(|value| in_eight_bits(value, 10)), [0, 0, 1, 16, 235, 255, 255, 255]);
        assert_eq!([7, 8, 4095].map(|value| in_eight_bits(value, 12)), [0, 1, 255]);
        assert_eq!([127, 128, 65535].map(|value| in_eight_bits(value, 16)), [0, 1, 255]);
        assert_eq!([1, 511].map(|value| in_eight_bits(value, 9)), [1, 255]);
        // With all values, 200 of 255 is 51400 of 65535 and no longer 51200 of 65536.
        assert!((0..=255).all(|value| in_all_of_eight_bits(value * 257, 16, false) == value as u8 && in_all_of_eight_bits(value, 8, true) == value as u8));
        assert_eq!([0, 2, 3, 802, 804, 1023].map(|value| in_all_of_eight_bits(value, 10, false)), [0, 0, 1, 200, 200, 255]);
        assert_eq!([0, 1, 512, 513, 514, 515, 1023].map(|value| in_all_of_eight_bits(value, 10, true)), [0, 1, 128, 128, 128, 129, 255]);
    }

    #[test]
    fn luma_is_made_of_r_g_and_b() {
        let color = ColorInfo { matrix_coefficients: Some(0), full_range: true, ..ColorInfo::default() };
        // Black, white, magenta, green, blue and red.
        let planes = vec![vec![0, 1023, 0, 1023, 0, 0], vec![0, 1023, 1023, 0, 1023, 0], vec![0, 1023, 1023, 0, 0, 1023]];
        let picture = hevc::Frame::<u16> {
            source_index: 0, random_access: true, width: 6, height: 1, depths: [10; 2], chroma_format: 3, planes, color, sample_aspect: None,
            is_interlaced: false,
        };
        assert_eq!(luma_of_rgb(&picture).unwrap().unwrap(), [0, 1023, 291, 732, 74, 217]);
        let deep = hevc::Frame { depths: [16; 2], planes: vec![vec![65535]; 3], ..picture };
        assert_eq!(luma_of_rgb(&deep).unwrap().unwrap(), [65535]);
        let other = hevc::Frame { depths: [16, 8], ..deep };
        assert_eq!(luma_of_rgb(&other).unwrap_err().code, "unsupported_bit_depth");
        assert!(luma_of_rgb(&hevc::Frame { chroma_format: 1, ..other }).unwrap().is_none());
    }

    #[test]
    fn access_units_are_divided_into_whole_units() {
        assert_eq!(split(&[0, 1, 7, 0, 0, 0, 2, 8, 9], 2).unwrap(), [&[7][..], &[], &[8, 9]]);
        for damaged in [&[0][..], &[0, 2, 7], &[0, 1, 7, 0]] {
            assert_eq!(split(damaged, 2).unwrap_err().code, "truncated");
        }
    }

    /// Three gray pictures of 16x16 by libaom and libvpx, with BT.709 and the full range.
    const AV1: [&[u8]; 3] = [
        b"\x12\x00\x0a\x0d\x00\x00\x00\x01\x9f\xf9\xb5\xf2\x20\x40\x40\x30\x80\x32\x0a\x10\x00\x9b\x00\x00\x02\x00\x00\x80\x05",
        b"\x12\x00\x32\x11\x30\x03\xc0\x80\x00\x00\x06\xd0\x00\x00\x02\x80\x00\x20\x00\x76\x90",
        b"\x12\x00\x32\x11\x30\x04\x01\x04\x00\x00\x06\xd0\x00\x00\x02\x80\x00\x20\x00\x75\x40",
    ];
    pub(crate) const VP9: [&[u8]; 3] = [
        b"\x82\x49\x83\x42\x50\x00\xf0\x00\xf6\x00\x38\x24\x1c\x18\x8c\x00\x00\x30\x60\x00\x00\x00\x77\xf0\x00",
        b"\x86\x00\x40\x92\x9c\x00\x54\x00\x00\x03\x60\x00\x00\x42\x40",
        b"\x86\x00\x40\x92\x9c\x00\x52\xe0\x00\x03\x60\x00\x00\x42\x40",
    ];

    fn access(samples: &[&[u8]]) -> Vec<R<AccessUnitIn>> {
        samples.iter().enumerate().map(|(i, data)| Ok(AccessUnitIn { data: data.to_vec(), pts: i as i64, dts: i as i64 })).collect()
    }

    /// The first sample of `AV1` whose last OBU does without its size.
    fn open_ended() -> Vec<u8> {
        let mut sample = AV1[0].to_vec();
        sample[17] &= !2;
        sample.remove(18);
        sample
    }

    #[test]
    fn the_last_obu_of_a_sample_may_lack_its_size() {
        assert!(matches!(sized(AV1[0]).unwrap(), Cow::Borrowed(_)));
        assert_eq!(*sized(&open_ended()).unwrap(), *AV1[0]);
        // A size of two bytes, and an extension of the header in front of it.
        let long = [&[0x12, 0, 0x34, 0x28][..], &[7; 200]].concat();
        assert_eq!(*sized(&long).unwrap(), *[&[0x12, 0, 0x36, 0x28, 200, 1][..], &[7; 200]].concat());
        for damaged in [&[0x92, 0][..], &[0x12], &[0x12, 5, 0], &[0x34], &[0x12, 0x80]] {
            assert_eq!(sized(damaged).unwrap_err().code, "invalid_bitstream");
        }
        let (_, frame) = decode_last(&Config::Av1(Vec::new()), access(&[&open_ended(), AV1[1]]), 25).unwrap();
        assert_eq!((frame.width, frame.height, frame.pts), (16, 16, 1));
    }

    #[test]
    fn the_stream_says_what_its_pictures_are() {
        let file = ColorInfo { colour_primaries: Some(9), matrix_coefficients: Some(9), ..ColorInfo::default() };
        for (config, sample) in [(Config::Av1(Vec::new()), AV1), (Config::Vp9(file), VP9)] {
            assert_eq!(config.stated().unwrap(), None, "the file alone does not know it");
            let stated = config.stated_by(sample[0]).unwrap().unwrap();
            assert_eq!((stated.width, stated.height), (16, 16));
            assert_eq!((stated.color.matrix_coefficients, stated.color.full_range), (Some(1), true));
            // VP9 has no number for the primaries, so that of the file counts.
            let is_vp9 = matches!(config, Config::Vp9(_));
            assert_eq!(stated.color.colour_primaries == Some(9), is_vp9);
            assert_eq!(config.stated_by(sample[1]).unwrap(), None);
            let (backend, frame) = decode_last(&config, access(&sample), 25).unwrap();
            assert_eq!(backend, config.backend_id());
            assert_eq!((frame.pts, frame.color), (2, stated.color));
        }
        // The same key picture of VP9 without a statement about the colours.
        let mut unknown = VP9[0].to_vec();
        unknown[4] = 0x10;
        let config = Config::Vp9(file);
        let expected = ColorInfo { full_range: true, ..file };
        assert_eq!(config.stated_by(&unknown).unwrap().unwrap().color, expected);
        assert_eq!(decode_last(&config, access(&[&unknown]), 25).unwrap().1.color, expected);
        // It says the same if the sample does not show it.
        let mut hidden = VP9[0].to_vec();
        hidden[0] &= !2;
        assert_eq!(config.stated_by(&hidden).unwrap(), config.stated_by(VP9[0]).unwrap());
        // The sequence header allows 32x32 (read by dav1d and libaom as 16x16).
        let smaller = b"\x12\x00\x0a\x0d\x00\x00\x00\x02\xab\xef\x9b\x5f\x22\x04\x04\x03\x08\x32\x0b\x12\x00\xf3\xc9\xb0\x00\x00\x20\x00\x08\x05";
        let av1 = Config::Av1(Vec::new());
        let stated = av1.stated_by(smaller).unwrap().unwrap();
        assert_eq!((stated.width, stated.height), (16, 16));
        let frame = decode_last(&av1, access(&[smaller]), 25).unwrap().1;
        assert_eq!((frame.width, frame.height), (16, 16));
        // The last OBU has no size, and there is no sequence header in front of it.
        assert_eq!(av1.stated_by(&open_ended()[17..]).unwrap(), None);
        let in_file = Config::Av1(AV1[0][2..17].to_vec());
        assert_eq!(in_file.stated().unwrap(), in_file.stated_by(AV1[0]).unwrap());
        assert_eq!(decode_last(&Config::Av1(AV1[0].to_vec()), access(&AV1), 25).err().unwrap().code, "invalid_header");
    }

    #[test]
    fn a_sample_that_shows_nothing_is_an_error_if_the_movie_shows_it() {
        // The picture is the same, but is not shown.
        let mut hidden = VP9[0].to_vec();
        hidden[0] &= !2;
        let config = Config::Vp9(ColorInfo::default());
        assert_eq!(decode_last(&config, access(&[&hidden]), 25).err().unwrap().code, "unsupported_format");
        assert!(decode_last(&config, access(&[&hidden, VP9[1]]), 25).is_ok());
        let helpers = Helpers::new(1);
        for (time, expected) in [(0, None), (-1, Some(vec![1]))] {
            let mut units = access(&[&hidden, VP9[1]]);
            units[0].as_mut().unwrap().pts = time;
            let mut seen = Vec::new();
            let result = decode_each(&config, &mut units.into_iter(), 25, &helpers, |frame| Ok(frame.pts), |pts| { seen.push(pts); Ok(()) });
            assert_eq!(result.ok().map(|()| seen), expected);
        }
        let mut sequence = LumaSequence::new(&config, 25).unwrap();
        for (unit, is_shown) in access(&[&hidden, VP9[1]]).into_iter().zip([false, true]) {
            assert_eq!(sequence.prepare(&unit.unwrap(), true, false).unwrap().refusal().is_none(), is_shown);
        }
    }

    #[test]
    fn places_with_colours_have_the_numbers_of_h264() {
        assert_eq!([(1, 1), (1, 0), (0, 0), (0, 1)].map(|places| chroma_format(true, places)), [1, 2, 3, 4]);
        assert_eq!(chroma_format(false, (1, 1)), 0);
        for places in [(1, 1), (1, 0), (0, 0), (0, 1)] {
            assert_eq!(places_of(chroma_format(true, places)), (1 << places.0, 1 << places.1));
        }
    }
}
