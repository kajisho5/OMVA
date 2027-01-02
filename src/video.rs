//! The video decoders behind one interface: the configuration that a sample entry
//! states, requests for frames, and the sequential form for luma samples. Which
//! samples a request has is decided in `picture.rs`.

use crate::h264::{self, AccessUnitIn, ColorInfo, DecodedFrame, Plane, Stated};
use crate::parallel::{self, Helpers};
use crate::{av1, corrupt, hevc, io_err, mpeg2, unsupported, vp8, vp9, PErr, R};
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
        }
    }

    /// What the parameter sets state about the pictures. `None` if they do not agree, or
    /// if the samples alone have them.
    /// Refuses what [`decode_each`] and [`decode_last`] cannot return.
    pub fn stated(&self) -> R<Option<Stated>> {
        let config = match self {
            Config::H264(config) => return h264::stated(config),
            Config::Hevc(config) => config,
            Config::Av1(units) => return self.accept_stated(av1::stated(units)?),
            Config::Vp9(_) | Config::Vp8(_) => return Ok(None),
            Config::Mpeg2(headers, color) => return self.accept_stated(mpeg2_stated(headers, color)?),
        };
        let mut stated = Vec::new();
        for set in config.sets()? {
            accept(set.is_fields)?;
            accept_chroma(set.chroma_format, "HEVC")?;
            stated.push(Stated { width: set.width, height: set.height, color: set.color, sample_aspect: set.sample_aspect });
        }
        // Without a set here, the samples have them.
        Ok(stated.first().copied().filter(|first| stated.iter().all(|other| other == first)))
    }

    /// The same for a key picture of another codec than H.264 and HEVC.
    pub fn stated_by(&self, sample: &[u8]) -> R<Option<Stated>> {
        match self {
            Config::Av1(_) => self.accept_stated(av1::stated(&sized(sample)?)?),
            Config::Vp9(color) => self.accept_stated(vp9::stated(sample)?.map(|(mut stated, format)| {
                stated.color = completed(stated.color, color);
                (stated, format)
            })),
            Config::Vp8(color) => self.accept_stated(vp8::key_size(sample).map(|(width, height)| {
                (Stated { width, height, color: completed(VP8_COLOR, color), sample_aspect: None }, 1)
            })),
            Config::Mpeg2(_, color) => self.accept_stated(mpeg2_stated(sample, color)?),
            _ => self.stated(),
        }
    }

    fn accept_stated(&self, stated: Option<(Stated, u32)>) -> R<Option<Stated>> {
        let Some((stated, chroma_format)) = stated else { return Ok(None) };
        accept_chroma(chroma_format, self.title())?;
        Ok(Some(stated))
    }

    /// The name of the codec for a message.
    fn title(&self) -> &'static str {
        match self {
            Config::H264(_) => "H.264",
            Config::Hevc(_) => "HEVC",
            Config::Av1(_) => "AV1",
            Config::Vp9(_) => "VP9",
            Config::Vp8(_) => "VP8",
            Config::Mpeg2(..) => "MPEG-2",
        }
    }
}

/// Its only colour space is that of BT.601 (RFC 6386 §9.2).
const VP8_COLOR: ColorInfo = ColorInfo {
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

fn mpeg2_stated(data: &[u8], file: &ColorInfo) -> R<Option<(Stated, u32)>> {
    Ok(mpeg2::stated(data)?.map(|(stated, format)| (Stated { color: mpeg2_color(stated.color, file), ..stated }, format)))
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

fn accept_chroma(format: u32, codec: &str) -> R<()> {
    match format {
        0 | 1 => Ok(()),
        _ => {
            let message = format!("the {codec} stream has colours at more places than 4:2:0, only that and pictures without colours can be used");
            Err(unsupported("unsupported_chroma_format", &message))
        }
    }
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

/// The form that the other programs work with: 8 bits and 4:2:0. Pictures without
/// colours get neutral ones.
fn frame(frame: &Picture, codec: &str, number: u32, pts: i64) -> R<DecodedFrame> {
    accept_chroma(frame.chroma_format, codec)?;
    let width = frame.width.div_ceil(2);
    let gray = || Plane { data: vec![128; width as usize * frame.height.div_ceil(2) as usize], stride: width };
    let plane = |index: usize| {
        let depth = frame.depths[(index > 0) as usize];
        let stride = if index > 0 { width } else { frame.width };
        let samples = frame.planes.get(index)?;
        Some(Plane { data: samples.iter().map(|&value| in_eight_bits(value, depth)).collect(), stride })
    };
    let planes = [0, 1, 2].map(|index| plane(index).unwrap_or_else(gray));
    Ok(DecodedFrame {
        source_index: number,
        pts,
        random_access: frame.random_access,
        width: frame.width,
        height: frame.height,
        planes,
        color: frame.color,
        sample_aspect: frame.sample_aspect,
        is_interlaced: frame.is_interlaced,
    })
}

/// A picture with its samples as the stream has them.
type Picture = hevc::Frame;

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
            SerialDecoder::Av1(decoder) => decoder.decode(&sized(&unit.data)?)?.pop().map(|frame| Picture {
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
            }),
            SerialDecoder::Vp9(decoder, color) => decoder.decode(&unit.data)?.pop().map(|frame| Picture {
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
            }),
            SerialDecoder::Vp8(decoder, color) => decoder.decode(&unit.data)?.map(|frame| Picture {
                source_index: number,
                random_access: frame.random_access,
                width: frame.width as u32,
                height: frame.height as u32,
                depths: [8; 2],
                chroma_format: 1,
                color: completed(VP8_COLOR, color),
                planes: frame.planes.map(|plane| plane.into_iter().map(u16::from).collect()).into(),
                sample_aspect: None,
                is_interlaced: false,
            }),
            SerialDecoder::Mpeg2(decoder, color) => decoder.decode(&unit.data)?.map(|frame| Picture {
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
            }),
        };
        let picture = picture.map(Arc::new);
        if matches!(self.decoder, SerialDecoder::Vp8(..)) {
            self.last = picture.or(self.last.take());
            return Ok((number, self.last.clone()));
        }
        Ok((number, picture))
    }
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

/// The frame of the last access unit alone. They are taken one after the other, so that
/// the memory does not grow with their number.
pub fn decode_last(config: &Config, units: impl IntoIterator<Item = R<AccessUnitIn>>, timescale: u32) -> R<(String, DecodedFrame)> {
    let config = match config {
        Config::H264(config) => return h264::decode_last("h264", config, units, timescale, None),
        Config::Hevc(config) => config,
        _ => return decode_last_serial(config, units),
    };
    let helpers = Helpers::new(parallel::processors() - 1);
    let (mut stream, mut units, mut last) = (Hevc::new(config)?, units.into_iter().peekable(), None);
    let job = |(number, pts, is_last, task): (u32, i64, bool, hevc::Task)| {
        let decoded = task.run(&helpers)?;
        if is_last { frame(&decoded.frame()?, "HEVC", number, pts).map(Some) } else { Ok(None) }
    };
    parallel::in_order(&helpers, job, |frame| frame.map(|frame| last = frame), |push, _| {
        while let Some(unit) = units.next() {
            let (unit, is_last) = (unit?, units.peek().is_none());
            match stream.prepare(&unit)? {
                (number, Some(task)) if !is_last || task.is_shown() => push((number, unit.pts, is_last, task), 0)?,
                (number, _) if is_last => return Err(not_shown(number)),
                _ => {}
            }
        }
        Ok(())
    })?;
    let last = last.ok_or_else(|| io_err("backend_failure", "the request has no last access unit"))?;
    Ok((Config::Hevc(config.clone()).backend_id().to_string(), last))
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
    Ok((config.backend_id().to_string(), frame(&picture, config.title(), number, pts)?))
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
    mut sink: impl FnMut(T) -> R<()>,
) -> R<()> {
    if let Some(mut stream) = Serial::new(config)? {
        let job = |(number, pts, picture): (u32, i64, Arc<Picture>)| finish(frame(&picture, config.title(), number, pts)?);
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
    let config = match config {
        Config::H264(config) => return h264::decode_each(config, units, timescale, helpers, finish, sink),
        Config::Hevc(config) => config,
        _ => return Err(io_err("backend_failure", "the codec has no decoder")),
    };
    let mut stream = Hevc::new(config)?;
    let job = |(number, pts, task): (u32, i64, hevc::Task)| {
        let decoded = task.run(helpers)?;
        if pts < 0 { Ok(None) } else { finish(frame(&decoded.frame()?, "HEVC", number, pts)?).map(Some) }
    };
    parallel::in_order(helpers, job, |result| result?.map_or(Ok(()), &mut sink), |push, _| {
        for unit in units {
            let unit = unit?;
            match stream.prepare(&unit)? {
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
    Hevc(Hevc),
    Serial(Serial),
}

impl<'a> LumaSequence<'a> {
    pub fn new(config: &'a Config, timescale: u32) -> R<Self> {
        if let Some(stream) = Serial::new(config)? {
            return Ok(LumaSequence(Sequence::Serial(stream)));
        }
        Ok(LumaSequence(match config {
            Config::H264(config) => Sequence::H264(h264::LumaSequence::new("h264", config, timescale, None)?),
            Config::Hevc(config) => Sequence::Hevc(Hevc::new(config)?),
            _ => return Err(io_err("backend_failure", "the codec has no decoder")),
        }))
    }

    /// Reads the headers of the next access unit. The picture can then be decoded on any thread,
    /// while this one goes on to the next. Codecs other than H.264 and HEVC are decoded here already. `is_needed` says
    /// whether others refer to it, and `is_shared` whether other threads decode pictures at the
    /// same time.
    pub fn prepare(&mut self, unit: &AccessUnitIn, is_needed: bool, is_shared: bool) -> R<LumaTask> {
        Ok(LumaTask(match &mut self.0 {
            Sequence::H264(sequence) => Task::H264(sequence.prepare(unit, is_needed, is_shared)?),
            Sequence::Hevc(stream) => match stream.prepare(unit)? {
                (number, Some(task)) => Task::Hevc(number, Box::new(task)),
                (number, None) => Task::Missing(number),
            },
            Sequence::Serial(stream) => match stream.decode(unit)? {
                (_, Some(picture)) => Task::Decoded(picture),
                (number, None) => Task::Missing(number),
            },
        }))
    }
}

/// A picture of a [`LumaSequence`] whose headers have been read. If it is dropped
/// instead of decoded, the pictures that refer to it fail.
pub struct LumaTask(Task);

enum Task {
    H264(h264::LumaTask),
    Hevc(u32, Box<hevc::Task>),
    Decoded(Arc<Picture>),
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
            Task::H264(_) | Task::Decoded(_) => None,
            Task::Hevc(number, task) => (!task.is_shown()).then(|| not_shown(*number)),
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
            Task::Decoded(picture) => {
                let Picture { width, height, depths: [depth, _], ref planes, color, .. } = *picture;
                let data = planes.first().ok_or_else(|| io_err("backend_failure", "a picture without samples"))?;
                Ok(look(&Luma { samples: Samples::More(data, depth), stride: width as usize, width, height, full_range: color.full_range }))
            }
            Task::Hevc(number, task) => {
                if is_examined && !task.is_shown() {
                    return Err(not_shown(number));
                }
                let decoded = task.run(helpers)?;
                let hevc::Luma { data, stride, width, height, depth, full_range } = decoded.luma()?;
                Ok(look(&Luma { samples: Samples::More(data, depth), stride, width, height, full_range }))
            }
        }
    }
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
        for (format, is_accepted) in [(0, true), (1, true), (2, false), (3, false), (4, false)] {
            assert_eq!(accept_chroma(format, "VP9").is_ok(), is_accepted);
        }
    }
}
