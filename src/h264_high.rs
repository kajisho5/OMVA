//! Decoding with native sample values, including monochrome and independent
//! colour planes (§8.1). The parent module decodes 4:2:0 with 8 bits, in bytes.
use super::*;

#[path = "h264_fields.rs"]
mod fields;
#[path = "h264_high_transform.rs"]
mod transform;
#[path = "h264_high_pred.rs"]
mod pred;
#[path = "h264_high_cavlc.rs"]
mod cavlc;
#[path = "h264_high_cabac.rs"]
mod cabac;
#[path = "h264_high_deblock.rs"]
mod deblock;
#[path = "h264_dpb.rs"]
pub mod dpb;
#[path = "h264_high_inter.rs"]
mod inter;
#[path = "h264_high_mc.rs"]
mod mc;

type Pixel = u16;
const CHROMA_BLOCKS: usize = 32;

#[derive(Clone, Copy, PartialEq)]
struct Layout {
    format: u32,
    depth: u32,
    chroma_depth: u32,
    separate: bool,
    coded_height: u32,
}

impl Default for Layout {
    fn default() -> Self { Self { format: 1, depth: 8, chroma_depth: 8, separate: false, coded_height: 0 } }
}

impl Layout {
    fn of(sps: &Sps) -> Self {
        Self { format: sps.chroma_format_idc, depth: 8 + sps.bit_depth_luma_minus8,
            chroma_depth: 8 + sps.bit_depth_chroma_minus8, separate: sps.separate_colour_plane_flag, coded_height: sps.frame_height() }
    }

    fn steps(self) -> (usize, usize) {
        match self.format {
            1 => (2, 2),
            2 => (2, 1),
            _ => (1, 1),
        }
    }
}

pub fn capabilities() -> Capabilities {
    Capabilities {
        profiles: vec![44, 66, 77, 100, 110, 122, 244],
        chroma_formats: vec![0, 1, 2, 3],
        bit_depths: (8..=14).collect(),
        ..super::capabilities()
    }
}

include!("h264_picture.rs");

impl Decoder {
    /// QP' values include the bit-depth offsets. Prediction and filtering
    /// still use signed, unprimed QP (§8.5.8, Table 8-15).
    fn quantiser(&self, inter: bool, qp: i32) -> transform::Quantiser {
        let depth = self.sps.bit_depth_luma_minus8 + 8;
        let chroma_depth = self.sps.bit_depth_chroma_minus8 + 8;
        let y = qp + 6 * (depth as i32 - 8);
        let c = |offset: i32| {
            let base = 6 * (chroma_depth as i32 - 8);
            let index = (qp + offset).clamp(-base, 51);
            base + if index < 30 { index } else { tables::QP_C_MAP[index as usize] }
        };
        let qp = [y, c(self.pps.chroma_qp_index_offset), c(self.pps.second_chroma_qp_index_offset)];
        let bypass = self.sps.qpprime_y_zero_transform_bypass_flag && y == 0;
        transform::Quantiser { inter, qp, bypass, depth, chroma_depth }
    }
}

#[derive(Default)]
pub struct Plane {
    pub data: Vec<u16>,
    /// In samples, after cropping.
    pub stride: u32,
    pub bit_depth: u32,
}

impl Plane {
    /// Planar raw video uses one byte through eight bits, then little-endian words.
    pub fn bytes(&self) -> Vec<u8> {
        if self.bit_depth <= 8 {
            self.data.iter().map(|&s| s as u8).collect()
        } else {
            self.data.iter().flat_map(|s| s.to_le_bytes()).collect()
        }
    }
}

pub struct DecodedFrame {
    pub source_index: u32,
    pub pts: i64,
    pub random_access: bool,
    pub width: u32,
    pub height: u32,
    /// In coded component order. The last two planes are empty for monochrome.
    pub planes: [Plane; 3],
    pub chroma_format_idc: u32,
    pub color: ColorInfo,
    pub sample_aspect: Option<(u16, u16)>,
    pub is_interlaced: bool,
}

impl DecodedFrame {
    fn empty(sps: &Sps, width: u32, height: u32, source_index: u32, pts: i64, random_access: bool, is_interlaced: bool) -> Self {
        Self { source_index, pts, random_access, width, height, planes: Default::default(),
            chroma_format_idc: sps.chroma_format_idc, color: sps.color(), sample_aspect: sps.sample_aspect, is_interlaced }
    }
}

struct CropRect {
    src_w: usize,
    left: usize,
    top: usize,
    w: usize,
    h: usize,
    layout: Layout,
}

impl CropRect {
    fn of(sps: &Sps, src_w: usize, w: u32, h: u32) -> Self {
        let (sx, sy) = sps.subsampling();
        let left = sps.crop_left as usize * sx;
        let top = sps.crop_top as usize * sy * (2 - sps.frame_mbs_only_flag as usize);
        Self { src_w, left, top, w: w as usize, h: h as usize, layout: Layout::of(sps) }
    }

    fn copy_planes(&self, y: &[Pixel], cb: &[Pixel], cr: &[Pixel]) -> [Plane; 3] {
        std::array::from_fn(|i| {
            let samples = [y, cb, cr][i];
            if samples.is_empty() { return Plane::default(); }
            let (sx, sy) = if i == 0 { (1, 1) } else { self.layout.steps() };
            let bit_depth = if i == 0 { self.layout.depth } else { self.layout.chroma_depth };
            let (w, h, stride) = (self.w / sx, self.h / sy, self.src_w / sx);
            let mut data = Vec::with_capacity(w * h);
            for r in 0..h {
                let at = (self.top / sy + r) * stride + self.left / sx;
                data.extend_from_slice(&samples[at..at + w]);
            }
            Plane { data, stride: w as u32, bit_depth }
        })
    }
}

/// Each independent colour plane has its own reference pictures, entropy
/// state and slice ordering. Other pictures run through a single decoder.
struct Components<'a> {
    streams: Vec<Sequence<'a>>,
}

impl<'a> Components<'a> {
    fn new(config: &'a Config, timescale: u32, deadline_ms: Option<u64>) -> R<Self> {
        let first = Sequence::new("h264", config, false, timescale, deadline_ms)?;
        let mut streams = vec![first];
        if streams[0].sps_map.values().any(|s| s.separate_colour_plane_flag) {
            for _ in 1..3 { streams.push(Sequence::new("h264", config, false, timescale, deadline_ms)?); }
        }
        Ok(Self { streams })
    }

    fn prepare(&mut self, unit: &AccessUnitIn, annex: bool, division: dpb::Division) -> R<Vec<Task>> {
        let len = self.streams[0].config.nal_length_size;
        let nals = split_nals(&unit.data, len)?;
        let separate = self.streams.len() == 3;
        let mut parts = [Vec::new(), Vec::new(), Vec::new()];
        if separate {
            for nal in &nals {
                if matches!(nal[0] & 31, 1 | 5) {
                    let head = rbsp_of_nal(&nal[..nal.len().min(64)])?;
                    let id = plane_id(&mut BitReader::new(&head))?;
                    parts[id].push(*nal);
                } else {
                    for part in &mut parts { part.push(*nal); }
                }
            }
        }
        let mut tasks: Vec<Task> = Vec::new();
        for (i, sequence) in self.streams.iter_mut().enumerate() {
            let mut task = if !separate && !annex {
                sequence.prepare(unit, division)?
            } else {
                let nals = if separate { &parts[i] } else { &nals };
                let split = if annex { nals.len() } else {
                    fields::second_field(nals, &mut sequence.sps_map, &mut sequence.pps_map)?
                };
                let mut current = sequence.prepare_picture(&nals[..split], unit.pts, division)?;
                if !annex && current.is_field() {
                    let other = sequence.prepare_picture(&nals[split..], unit.pts, division)?;
                    current.check_field(&other)?;
                    current.second = Some(Box::new(other));
                }
                current
            };
            if !is_small_enough(&task.sps) {
                return Err(crate::unsupported("dimensions_exceeded", "high-depth picture buffer exceeds the decoder limit"));
            }
            if task.sps.separate_colour_plane_flag != separate {
                return Err(crate::unsupported("unsupported_chroma_format", "change of independent colour plane mode"));
            }
            if separate && task.sps.bit_depth_chroma_minus8 != task.sps.bit_depth_luma_minus8 {
                return Err(invalid_bitstream("different sample depths in separate colour planes"));
            }
            if let Some(first) = tasks.first() {
                let a = &first.slices[0].header;
                let b = &task.slices[0].header;
                if first.poc != task.poc || first.sps.id != task.sps.id || first.pool.size != task.pool.size
                    || a.frame_num != b.frame_num || a.field_pic != b.field_pic || a.bottom_field != b.bottom_field
                    || a.idr_pic_id != b.idr_pic_id {
                    return Err(invalid_bitstream("independent colour planes belong to different pictures"));
                }
                task.source_index = first.source_index;
            }
            tasks.push(task);
        }
        Ok(tasks)
    }
}

/// Bound stored pictures, whose samples have two bytes, before allocating even the first
/// sample array. All profiles in Annex A are limited to 139264 macroblocks in a frame.
fn is_small_enough(sps: &Sps) -> bool {
    let mbs = u64::from(sps.frame_width() / 16) * u64::from(sps.frame_height() / 16);
    let chroma = [0, 256, 512, 1024][sps.chroma_format_idc.min(3) as usize];
    let infos = if sps.separate_colour_plane_flag { 3 } else { 1 };
    let bytes = 512 + chroma + std::mem::size_of::<MbInfo>() as u64 * infos;
    mbs <= 139264 && mbs * bytes * (u64::from(sps.max_num_ref_frames) + 2) <= 1 << 30
}

fn reconstruct(tasks: Vec<Task>) -> R<DecodedFrame> {
    let mut tasks = tasks.into_iter();
    let mut frame = tasks.next().ok_or_else(|| invalid_bitstream("missing luma picture"))?.run()?.into_frame()?;
    for (slot, task) in frame.planes[1..].iter_mut().zip(tasks) {
        let [plane, _, _] = task.run()?.into_frame()?.planes;
        *slot = plane;
    }
    Ok(frame)
}

/// A request in the sequential form that gets each access unit by a call, in decoding
/// order. After an error it must not be used any more.
pub(crate) struct Pictures<'a>(Components<'a>);

/// A picture whose headers have been read. It can be decoded at any time and on any thread.
/// If it is dropped instead, the pictures that refer to it fail.
pub(crate) struct PictureTask(Vec<Task>);

impl<'a> Pictures<'a> {
    pub fn new(config: &'a Config, timescale: u32) -> R<Self> {
        Ok(Pictures(Components::new(config, timescale, None)?))
    }

    /// As [`super::LumaSequence::prepare`] does it.
    pub fn prepare(&mut self, unit: &AccessUnitIn, is_needed: bool, is_shared: bool) -> R<PictureTask> {
        let numbers: Vec<_> = self.0.streams.iter().map(|stream| stream.refstate.numbers()).collect();
        let tasks = self.0.prepare(unit, false, if is_shared { dpb::PARTS } else { dpb::WHOLE });
        if !is_needed {
            for (stream, numbers) in self.0.streams.iter_mut().zip(numbers) {
                stream.refstate.set_numbers(numbers);
            }
        }
        tasks.map(PictureTask)
    }
}

impl PictureTask {
    pub fn run(self) -> R<DecodedFrame> {
        reconstruct(self.0)
    }
}

/// Decode length-prefixed access units, returning frames in presentation order.
pub fn decode(config: &Config, units: &[AccessUnitIn], timescale: u32, deadline_ms: Option<u64>) -> R<Vec<DecodedFrame>> {
    check_request("h264", config, units.is_empty(), timescale, deadline_ms)?;
    let mut decoder = Components::new(config, timescale, deadline_ms)?;
    let mut frames = Vec::new();
    for (index, unit) in units.iter().enumerate() {
        let mut frame = reconstruct(decoder.prepare(unit, false, dpb::WHOLE)?)?;
        frame.source_index = index as u32;
        frames.push(frame);
    }
    frames.sort_by_key(|frame| (frame.pts, frame.source_index));
    Ok(frames)
}

/// Deliver cropped frames in display order. PTS is the picture order count
/// within the current IDR interval.
pub fn decode_annex_b(data: &[u8], mut sink: impl FnMut(DecodedFrame) -> R<()>) -> R<()> {
    let (config, units) = access_units::<true>(data)?;
    let mut sequence = Components::new(&config, 1, None)?;
    let mut units = units.into_iter();
    let mut waiting: Vec<DecodedFrame> = Vec::new();
    let mut last = None;
    while let Some(unit) = units.next() {
        let mut tasks = sequence.prepare(&unit, true, dpb::WHOLE)?;
        if tasks[0].is_field() {
            let next = units.next().ok_or_else(|| invalid_bitstream("missing complementary field"))?;
            for (task, second) in tasks.iter_mut().zip(sequence.prepare(&next, true, dpb::WHOLE)?) {
                task.check_field(&second)?;
                task.second = Some(Box::new(second));
            }
        }
        let y = &tasks[0];
        let poc = i64::from(y.second.as_ref().map_or(y.poc, |other| y.poc.min(other.poc)));
        if y.slices[0].header.is_idr {
            while let Some(frame) = waiting.pop() { sink(frame)?; }
            last = None;
        }
        if last.is_some_and(|prev| poc < prev) {
            return Err(invalid_bitstream("H.264 picture exceeds the reorder window"));
        }
        let mut frame = reconstruct(tasks)?;
        frame.pts = poc;
        let before = waiting.partition_point(|f| f.pts > poc);
        waiting.insert(before, frame);
        if waiting.len() > 16 {
            if let Some(first) = waiting.pop() {
                last = Some(first.pts);
                sink(first)?;
            }
        }
    }
    while let Some(frame) = waiting.pop() { sink(frame)?; }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As the test of the same name for the decoder of bytes, which also makes the request.
    #[test]
    fn a_picture_that_is_not_needed_leaves_no_trace() {
        let (config, [first, skipped]) = super::super::tests::repeated_request();
        let mut pictures = Pictures::new(&config, 90000).expect("a stream");
        for is_needed in [false, true] {
            assert!(pictures.prepare(&first, true, false).and_then(PictureTask::run).is_ok());
            let numbers = pictures.0.streams[0].refstate.numbers();
            assert!(pictures.prepare(&skipped, is_needed, false).and_then(PictureTask::run).is_ok());
            assert_eq!(pictures.0.streams[0].refstate.numbers() != numbers, is_needed);
        }
    }

    /// The pictures of 8K with three references need about 500 MB in 4:2:0, and twice as
    /// much in 4:4:4, before what is kept about each macroblock.
    #[test]
    fn the_memory_depends_on_the_chroma_format() {
        let (config, [first, _]) = super::super::tests::repeated_request();
        let mut pictures = Pictures::new(&config, 90000).expect("a stream");
        pictures.prepare(&first, true, false).expect("a picture");
        let mut sps = pictures.0.streams[0].sps_map.values().next().expect("a parameter set").clone();
        (sps.pic_width_in_mbs_minus1, sps.pic_height_in_map_units_minus1, sps.frame_mbs_only_flag) = (479, 269, true);
        sps.max_num_ref_frames = 3;
        for (format, fits) in [(0, true), (1, true), (2, true), (3, false)] {
            sps.chroma_format_idc = format;
            assert_eq!(is_small_enough(&sps), fits, "chroma_format_idc {format}");
        }
    }
}
