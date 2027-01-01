//! The video decoders behind one interface: the configuration that a sample entry
//! states, requests for frames, and the sequential form for luma samples. Which
//! samples a request has is decided in `picture.rs`.

use crate::h264::{self, AccessUnitIn, DecodedFrame, Plane, Stated};
use crate::parallel::{self, Helpers};
use crate::{corrupt, hevc, io_err, unsupported, PErr, R};

/// What a decoder needs before the first sample.
#[derive(Debug, Clone, PartialEq)]
pub enum Config {
    H264(h264::Config),
    Hevc(HevcConfig),
}

#[derive(Debug, Clone, PartialEq)]
pub struct HevcConfig {
    /// The parameter sets and the other NAL units of the hvcC box.
    pub units: Vec<Vec<u8>>,
    pub nal_length_size: usize,
}

impl Config {
    pub fn nal_length_size(&self) -> usize {
        match self {
            Config::H264(config) => config.nal_length_size,
            Config::Hevc(config) => config.nal_length_size,
        }
    }

    pub fn codec_name(&self) -> &'static str {
        match self {
            Config::H264(_) => "h264",
            Config::Hevc(_) => "hevc",
        }
    }

    pub fn backend_id(&self) -> &'static str {
        match self {
            Config::H264(_) => h264::capabilities().backend_id,
            Config::Hevc(_) => "omva-cpu-hevc",
        }
    }

    /// What the parameter sets state about the pictures. `None` if they do not agree.
    /// Refuses what [`decode_each`] and [`decode_last`] cannot return.
    pub fn stated(&self) -> R<Option<Stated>> {
        let config = match self {
            Config::H264(config) => return h264::stated(config),
            Config::Hevc(config) => config,
        };
        let mut stated = Vec::new();
        for set in config.sets()? {
            accept(set.is_fields)?;
            accept_chroma(set.chroma_format)?;
            stated.push(Stated { width: set.width, height: set.height, color: set.color, sample_aspect: set.sample_aspect });
        }
        // Without a set here, the samples have them.
        Ok(stated.first().copied().filter(|first| stated.iter().all(|other| other == first)))
    }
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

fn accept_chroma(format: u32) -> R<()> {
    match format {
        0 | 1 => Ok(()),
        _ => Err(unsupported("unsupported_chroma_format", "the HEVC stream has 4:2:2 or 4:4:4 colours, only 4:2:0 and pictures without colours can be used")),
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
fn frame(decoded: &hevc::Decoded, number: u32, pts: i64) -> R<DecodedFrame> {
    let frame = decoded.frame()?;
    accept_chroma(frame.chroma_format)?;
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
    })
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
    };
    let helpers = Helpers::new(parallel::processors() - 1);
    let (mut stream, mut units, mut last) = (Hevc::new(config)?, units.into_iter().peekable(), None);
    let job = |(number, pts, is_last, task): (u32, i64, bool, hevc::Task)| {
        let decoded = task.run(&helpers)?;
        if is_last { frame(&decoded, number, pts).map(Some) } else { Ok(None) }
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
    let config = match config {
        Config::H264(config) => return h264::decode_each(config, units, timescale, helpers, finish, sink),
        Config::Hevc(config) => config,
    };
    let mut stream = Hevc::new(config)?;
    let job = |(number, pts, task): (u32, i64, hevc::Task)| {
        let decoded = task.run(helpers)?;
        if pts < 0 { Ok(None) } else { finish(frame(&decoded, number, pts)?).map(Some) }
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
}

impl<'a> LumaSequence<'a> {
    pub fn new(config: &'a Config, timescale: u32) -> R<Self> {
        Ok(LumaSequence(match config {
            Config::H264(config) => Sequence::H264(h264::LumaSequence::new("h264", config, timescale, None)?),
            Config::Hevc(config) => Sequence::Hevc(Hevc::new(config)?),
        }))
    }

    /// Reads the headers of the next access unit. The picture can then be decoded on any
    /// thread, while this one goes on to the next. `is_needed` says whether others refer
    /// to it, and `is_shared` whether other threads decode pictures at the same time.
    pub fn prepare(&mut self, unit: &AccessUnitIn, is_needed: bool, is_shared: bool) -> R<LumaTask> {
        Ok(LumaTask(match &mut self.0 {
            Sequence::H264(sequence) => Task::H264(sequence.prepare(unit, is_needed, is_shared)?),
            Sequence::Hevc(stream) => match stream.prepare(unit)? {
                (number, Some(task)) => Task::Hevc(number, Box::new(task)),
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
            Task::H264(_) => None,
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
mod tests {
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
}
