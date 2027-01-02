//! Pictures in byte streams, as transport streams contain them: where each of them
//! begins and ends, what its decoder needs, and the arrangement that a movie has
//! instead (docs/mpegts-spec.md, §5).

use crate::h264::{parse_pps, parse_slice_header, parse_sps, rbsp, start_code, BitReader, Mmco, Pps, SliceHeader, Sps};
use crate::input::{Input, Source};
use crate::mux::boxes::boxed;
use crate::mux::new_entries::{self, PictureFacts};
use crate::{corrupt, h265, unsupported, PErr, R};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;

/// No unit is longer than this.
const LONGEST: usize = 1 << 28;

/// The pictures of a stream that is all there.
pub fn pictures(data: &Input, codec: Option<Units>, mut marks: Marks) -> R<Video> {
    let (mut units, mut mpeg) = (codec, Mpeg::default());
    let (mut base, mut buffer) = (0, Vec::new());
    while base < data.length() {
        buffer.extend(data.bytes(base + buffer.len() as u64, 1 << 18)?);
        let is_last = base + buffer.len() as u64 == data.length();
        let used = match &mut units {
            Some(units) => units.read(&buffer, base, &mut marks, is_last)?,
            None => mpeg.read(&buffer, base, &mut marks, is_last)?,
        };
        base += used as u64;
        buffer.drain(..used);
        if is_last {
            break;
        }
    }
    match units {
        Some(units) => units.finish(),
        None => mpeg.finish(),
    }
}

/// The times that the packets of a stream state, each with the position at which its
/// packet begins. They are in ticks of 90 kHz.
#[derive(Default)]
pub struct Marks(VecDeque<(u64, Option<i64>)>);

impl Marks {
    pub fn add(&mut self, at: u64, time: Option<i64>) {
        self.0.push_back((at, time));
    }

    /// The time of what begins at the position `at`, if it is the first thing that begins
    /// in its packet. It is asked for with rising positions.
    pub fn take(&mut self, at: u64) -> Option<i64> {
        let mut time = None;
        while self.0.front().is_some_and(|mark| mark.0 <= at) {
            time = self.0.pop_front().and_then(|mark| mark.1);
        }
        time
    }
}

/// Splits a stream into what stands between its start codes.
#[derive(Default)]
struct Codes {
    /// Where the present unit begins, behind its start code.
    unit: Option<u64>,
    /// Up to here there is no other start code.
    searched: u64,
}

impl Codes {
    /// Call `each` with the position and the content of every unit that ends within
    /// `data`, which begins at the position `base` of the stream. Returns how many bytes
    /// of `data` are not needed any more.
    fn split(&mut self, data: &[u8], base: u64, is_end: bool, mut each: impl FnMut(u64, &[u8]) -> R<()>) -> R<usize> {
        let end = base + data.len() as u64;
        let content = |from: u64, to: u64| {
            let unit = &data[(from - base) as usize..(to - base) as usize];
            // Zeros behind a unit belong to none (H.264, §B.1).
            &unit[..unit.iter().rposition(|&byte| byte != 0).map_or(0, |last| last + 1)]
        };
        loop {
            let from = self.searched.max(base);
            let Some(code) = start_code(&data[(from - base) as usize..]) else { break };
            let at = from + code as u64;
            if let Some(unit) = self.unit {
                each(unit, content(unit, at))?;
            }
            (self.unit, self.searched) = (Some(at + 3), at + 3);
        }
        if is_end {
            if let Some(unit) = self.unit.take() {
                each(unit, content(unit, end))?;
            }
            return Ok(data.len());
        }
        // A start code can begin with the last two bytes.
        self.searched = self.searched.max(end.saturating_sub(2)).max(base);
        let needed = self.unit.unwrap_or(self.searched);
        if end - needed > LONGEST as u64 {
            return Err(unsupported("unsupported_format", "a part of a picture has more than 256 MiB"));
        }
        Ok((needed - base) as usize)
    }
}

/// A picture, in the order of the stream.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Picture {
    pub offset: u64,
    pub size: u32,
    /// When it is shown, in ticks of 90 kHz.
    pub time: i64,
    /// Whether a decoder can begin with it.
    pub sync: bool,
}

/// What a stream of pictures becomes in a movie.
pub struct Video {
    pub entry: Vec<u8>,
    /// The size in which the pictures are shown.
    pub size: (f64, f64),
    pub pictures: Vec<Picture>,
    /// For how long the last one is shown, if the stream states it.
    pub last: Option<i64>,
    /// For how long a picture is shown at the rate that the stream states.
    pub usual: Option<i64>,
    /// Pictures in front of this time need others that the stream does not contain.
    pub hidden: Option<i64>,
    /// The bytes in which the offsets count, if they are not those of the stream.
    pub arranged: Option<Arrangement>,
    pub left_out: Vec<String>,
}

fn invalid(message: &str) -> PErr {
    corrupt("invalid_bitstream", message)
}

fn not_supported(message: &str) -> PErr {
    unsupported("unsupported_format", message)
}

/// What stands in front of the first picture that a decoder can begin with, and pictures
/// behind it that refer to that, are the rest of something that the stream does not contain.
fn beginning(count: usize) -> Option<String> {
    (count > 0).then(|| format!("{count} pictures at the beginning, which refer to pictures that are not in the file"))
}

/// Whether a picture is shown before another one. What states no time is not.
fn is_before(time: Option<i64>, other: Option<i64>) -> bool {
    time.zip(other).is_some_and(|(time, other)| time < other)
}

fn no_time() -> PErr {
    not_supported("a picture states no time at which it is shown")
}

// ===================== H.264 and HEVC =====================

/// A NAL unit of the stream.
#[derive(Clone, Copy)]
struct Unit {
    at: u64,
    size: u32,
    is_set: bool,
}

/// The units of a stream, each with its length in front of it instead of a start code.
pub struct Arrangement {
    /// Where each unit begins in the arrangement, with its length, and where in the
    /// stream, without its start code.
    units: Vec<(u64, u64)>,
    length: u64,
}

impl Arrangement {
    /// The arrangement of `stream`.
    pub fn of(self, stream: Arc<dyn Source + Send + Sync>) -> Arranged {
        Arranged { arrangement: self, stream }
    }
}

pub struct Arranged {
    arrangement: Arrangement,
    stream: Arc<dyn Source + Send + Sync>,
}

impl Source for Arranged {
    fn length(&self) -> u64 {
        self.arrangement.length
    }

    fn read_at(&self, mut at: u64, mut into: &mut [u8]) -> R<()> {
        let units = &self.arrangement.units;
        let mut index = units.partition_point(|unit| unit.0 <= at).saturating_sub(1);
        while !into.is_empty() {
            let &(start, from) = units.get(index).ok_or_else(|| PErr::new("io_error", "io_error", "read behind the end of the data"))?;
            let end = units.get(index + 1).map_or(self.arrangement.length, |next| next.0);
            let inside = at - start;
            let count = if inside < 4 {
                let length = ((end - start - 4) as u32).to_be_bytes();
                let count = into.len().min(4 - inside as usize);
                into[..count].copy_from_slice(&length[inside as usize..][..count]);
                count
            } else {
                let count = into.len().min((end - at) as usize);
                self.stream.read_at(from + inside - 4, &mut into[..count])?;
                count
            };
            at += count as u64;
            into = &mut into[count..];
            index += (at == end) as usize;
        }
        Ok(())
    }
}

/// What the header of a slice of H.264 tells about its picture.
#[derive(Clone, Copy, PartialEq)]
struct Slice {
    parameters: u32,
    number: u32,
    /// Of a field: whether it is the one below.
    field: Option<bool>,
    is_reference: bool,
    instant: Option<u32>,
    order: (u32, i32),
}

impl Slice {
    /// Whether both belong to one picture (§7.4.1.2.4).
    fn continues(&self, before: &Slice) -> bool {
        self == before
    }

    /// Whether this is the other field of the frame that begins with `first`
    /// (§3.36, §3.37).
    fn completes(&self, first: &Slice) -> bool {
        let is_opposite = matches!((first.field, self.field), (Some(a), Some(b)) if a != b);
        is_opposite && self.number == first.number && self.instant.is_none() && self.is_reference == first.is_reference
    }
}

/// A picture, as the stream has it.
struct Coded {
    /// The number of its first unit, and how many it has.
    first: usize,
    count: usize,
    time: Option<i64>,
    /// Whether decoding can begin here without anything in front of it, and whether the
    /// pictures that are shown before it need something in front of it.
    sync: bool,
    is_entry: bool,
    is_open: bool,
    /// The first slice, as long as the other field of its frame can follow.
    field: Option<Slice>,
    slice: Option<Slice>,
    /// Where it is among those that are shown, as [`Order`] has it.
    place: (u64, i64),
}

/// The order in which the pictures of H.264 are shown (§8.2.1), for containers that only
/// state the one in which they are decoded.
#[derive(Default)]
struct Order {
    sequences: HashMap<u32, Sps>,
    sets: HashMap<u32, Pps>,
    /// How many pictures have begun that are shown behind everything in front of them.
    groups: u64,
    /// Of the last picture to which others refer.
    high: i64,
    low: i64,
    /// Of the last picture.
    number: u32,
    offset: i64,
}

impl Order {
    /// The place of the picture that begins with the slice `unit`.
    fn of(&mut self, number: u8, unit: &[u8]) -> R<(u64, i64)> {
        let data = rbsp(&unit[1..unit.len().min(1 << 12)]);
        let mut bits = BitReader::new(&data);
        (bits.ue()?, bits.ue()?);
        let parameters = self.sets.get(&bits.ue()?);
        let Some((pps, sps)) = parameters.and_then(|pps| Some((pps, self.sequences.get(&pps.sps_id)?))) else {
            // No decoder can begin here.
            return Ok((self.groups, 0));
        };
        let slice = parse_slice_header(&mut BitReader::new(&data), sps, pps, number as u32, (unit[0] >> 5 & 3) as u32)?;
        let sps = sps.clone();
        self.place(&sps, &slice)
    }

    fn place(&mut self, sps: &Sps, slice: &SliceHeader) -> R<(u64, i64)> {
        if slice.is_idr {
            self.groups += 1;
            (self.high, self.low, self.number, self.offset) = (0, 0, 0, 0);
        }
        let is_reference = slice.nal_ref_idc != 0;
        if slice.frame_num < self.number {
            self.offset += 1 << (sps.log2_max_frame_num_minus4 + 4).min(16);
        }
        self.number = slice.frame_num;
        let count = match sps.pic_order_cnt_type {
            0 => {
                let (all, low) = (1i64 << (sps.log2_max_pic_order_cnt_lsb_minus4 + 4).min(16), slice.pic_order_cnt_lsb as i64);
                let high = match low - self.low {
                    less if less <= -all / 2 => self.high + all,
                    more if more > all / 2 => self.high - all,
                    _ => self.high,
                };
                if is_reference {
                    (self.high, self.low) = (high, low);
                }
                high + low + if slice.field_pic { 0 } else { slice.delta_pic_order_cnt_bottom.min(0) as i64 }
            }
            1 => return Err(not_supported("the container does not state when the pictures are shown, and pic_order_cnt_type 1 is not supported there")),
            _ => 2 * (self.offset + slice.frame_num as i64) - !is_reference as i64,
        };
        if slice.mmcos.iter().any(|operation| matches!(operation, Mmco::ClearAll)) {
            // As if this was an IDR picture, for those behind it (§8.2.1).
            self.groups += 1;
            (self.high, self.number, self.offset) = (0, 0, 0);
            self.low = if slice.field_pic { 0 } else { (-slice.delta_pic_order_cnt_bottom as i64).max(0) };
            return Ok((self.groups, 0));
        }
        Ok((self.groups, count))
    }
}

/// A frame has the place of the field that is shown first (8.2.1, equation 8-1).
#[test]
fn the_earlier_field_decides_about_a_frame() {
    use crate::h264::field_tests::{header, sps};
    let mut order = Order::default();
    let places = [(0, 0), (4, 0), (4, 1), (4, -3)].map(|(low, below)| {
        let mut slice = header(u32::from(low > 0), None, low);
        slice.delta_pic_order_cnt_bottom = below;
        order.place(&sps(), &slice).unwrap()
    });
    assert_eq!(places, [(1, 0), (1, 4), (1, 4), (1, 1)]);
}

#[derive(Clone, Copy, PartialEq)]
pub enum Codec {
    H264,
    Hevc,
}

/// Reads the pictures of H.264 and HEVC.
pub struct Units {
    codec: Codec,
    codes: Codes,
    units: Vec<Unit>,
    pictures: Vec<Coded>,
    /// The units from this one on belong to the picture whose first slice follows. And
    /// where the first of them begins, even if it is not kept.
    pending: usize,
    begins: Option<u64>,
    /// Whether a unit said that the picture in front of it has ended.
    is_separated: bool,
    recovers: bool,
    /// The parameter sets by type and number, as they were first.
    sets: BTreeMap<(u8, u32), Vec<u8>>,
    /// Whether one of them was replaced.
    is_changed: bool,
    sequences: BTreeMap<u32, Sps>,
    /// To which sequence each picture parameter set belongs.
    belongs: BTreeMap<u32, u32>,
    shown: Option<Shape>,
    /// For how long a picture is shown, in ticks of 90 kHz.
    usual: Option<i64>,
    other_views: bool,
    order: Option<Order>,
}

/// The stored size of pictures, and the shape of their samples.
type Shape = ((u32, u32), Option<(u16, u16)>);

impl Units {
    pub fn new(codec: Codec) -> Units {
        Units {
            codec,
            codes: Codes::default(),
            units: Vec::new(),
            pictures: Vec::new(),
            pending: 0,
            begins: None,
            is_separated: false,
            recovers: false,
            sets: BTreeMap::new(),
            is_changed: false,
            sequences: BTreeMap::new(),
            belongs: BTreeMap::new(),
            shown: None,
            usual: None,
            other_views: false,
            order: None,
        }
    }

    /// The times count the pictures of H.264 in the order in which they are decoded. Each
    /// gets the one that it has in the order in which they are shown.
    pub fn ordered(self) -> Units {
        Units { order: Some(Order::default()), ..self }
    }

    pub fn read(&mut self, data: &[u8], base: u64, marks: &mut Marks, is_end: bool) -> R<usize> {
        let mut codes = std::mem::take(&mut self.codes);
        let consumed = codes.split(data, base, is_end, |at, unit| self.unit(at, unit, marks));
        self.codes = codes;
        consumed
    }

    fn unit(&mut self, at: u64, unit: &[u8], marks: &mut Marks) -> R<()> {
        let Some(&first) = unit.first() else { return Ok(()) };
        let (number, is_slice) = match self.codec {
            Codec::H264 => (first & 31, matches!(first & 31, 1..=5)),
            Codec::Hevc => (first >> 1 & 63, first & 64 == 0),
        };
        let layer = if self.codec == Codec::Hevc { (first & 1) << 5 | unit.get(1).ok_or_else(|| invalid("a NAL unit ends inside its header"))? >> 3 } else { 0 };
        let separates = match self.codec {
            Codec::H264 => matches!(number, 6..=9 | 14..=18),
            // Those of other layers don't count (§7.4.2.4.4).
            Codec::Hevc => layer == 0 && matches!(number, 32..=35 | 39 | 41..=44 | 48..=55),
        };
        if separates && !self.is_separated {
            (self.is_separated, self.begins) = (true, Some(at - 3));
        }
        // The second view of a stereoscopic stream, and layers that add details. Decoders
        // for one view ignore them.
        if layer > 0 || self.codec == Codec::H264 && matches!(number, 14 | 15 | 20 | 21) {
            self.other_views = true;
            return Ok(());
        }
        let is_set = match (self.codec, number) {
            // The start of an access unit, and bytes that only fill.
            (Codec::H264, 9 | 12) | (Codec::Hevc, 35 | 38) => return Ok(()),
            (Codec::H264, 7 | 8) | (Codec::Hevc, 32..=34) => {
                self.set(number, unit)?;
                true
            }
            _ => false,
        };
        if self.codec == Codec::H264 && number == 6 {
            self.recovers |= recovers(unit);
        }
        let size = u32::try_from(unit.len()).map_err(|_| not_supported("a part of a picture is too long"))?;
        self.units.push(Unit { at, size, is_set });
        if is_slice {
            self.slice(at, number, unit, marks)?;
        } else if !self.is_separated && !self.pictures.is_empty() {
            self.extend();
        }
        Ok(())
    }

    /// Add the pending units to the last picture.
    fn extend(&mut self) {
        if let Some(last) = self.pictures.last_mut() {
            last.count = self.units.len() - last.first;
            self.pending = self.units.len();
        }
    }

    fn set(&mut self, number: u8, unit: &[u8]) -> R<()> {
        let id = match (self.codec, number) {
            (Codec::H264, 7) => {
                let sps = parse_sps(&rbsp(&unit[1..]))?;
                self.shape((sps.display_size(), sps.sample_aspect))?;
                self.usual = sps.tick.and_then(|(units, scale)| ticks(2 * units as i64, scale));
                let id = sps.id;
                if let Some(order) = &mut self.order {
                    order.sequences.insert(id, sps.clone());
                }
                self.sequences.insert(id, sps);
                id
            }
            (Codec::H264, _) => {
                if let Some(order) = &mut self.order {
                    let pps = parse_pps(&rbsp(&unit[1..]), &order.sequences)?;
                    order.sets.insert(pps.id, pps);
                }
                let data = rbsp(&unit[1..unit.len().min(32)]);
                let mut bits = BitReader::new(&data);
                let id = bits.ue()?;
                self.belongs.insert(id, bits.ue()?);
                id
            }
            (_, 32) => unit.get(2).map_or(0, |byte| byte as &u8 >> 4) as u32,
            (_, 33) => {
                let sps = h265::read_sps(unit)?;
                let [left, right, top, bottom] = sps.cropped;
                self.shape(((sps.size.0 - left - right, sps.size.1 - top - bottom), sps.sample_aspect))?;
                self.usual = sps.tick.and_then(|(units, scale)| ticks(units as i64, scale));
                sps.id
            }
            _ => BitReader::new(&rbsp(&unit[2.min(unit.len())..unit.len().min(32)])).ue()?,
        };
        let known = self.sets.entry((number, id)).or_insert_with(|| unit.to_vec());
        self.is_changed |= known != unit;
        Ok(())
    }

    fn shape(&mut self, shape: Shape) -> R<()> {
        let known = *self.shown.get_or_insert(shape);
        if known == shape { Ok(()) } else { Err(not_supported("the size of the pictures changes within the stream")) }
    }

    fn slice(&mut self, at: u64, number: u8, unit: &[u8], marks: &mut Marks) -> R<()> {
        let mut slice = None;
        // Partitions B and C follow the one that has the header.
        let begins = match self.codec {
            Codec::H264 if matches!(number, 3 | 4) => false,
            Codec::H264 => {
                slice = self.slice_header(number, unit)?;
                let before = self.pictures.last().and_then(|picture| picture.slice);
                match (slice, before) {
                    (Some(slice), Some(before)) => !slice.continues(&before),
                    // Without its parameter sets, only the number of its first macroblock counts.
                    _ => unit.get(1).is_some_and(|byte| byte & 0x80 != 0),
                }
            }
            Codec::Hevc => unit.get(2).is_some_and(|byte| byte & 0x80 != 0),
        };
        let begins = begins || self.is_separated || self.pictures.is_empty();
        let start = self.begins.take().unwrap_or(at - 3);
        self.is_separated = false;
        let recovers = std::mem::take(&mut self.recovers);
        if !begins {
            self.extend();
            return Ok(());
        }
        let time = marks.take(start);
        let place = match &mut self.order {
            Some(order) => order.of(number, unit)?,
            None => Default::default(),
        };
        if let (Some(slice), Some(last)) = (slice, self.pictures.last_mut()) {
            if last.field.take().is_some_and(|first| slice.completes(&first)) {
                last.slice = Some(slice);
                last.time = last.time.or(time);
                self.extend();
                return Ok(());
            }
        }
        let (sync, is_entry) = match self.codec {
            Codec::H264 => (number == 5, number == 5 || recovers),
            Codec::Hevc => (matches!(number, 16..=21), matches!(number, 16..=21)),
        };
        let is_open = !matches!((self.codec, number), (Codec::H264, 5) | (Codec::Hevc, 19 | 20));
        let first = self.pending;
        let field = slice.filter(|slice| slice.field.is_some());
        self.pictures.push(Coded { first, count: 0, time, sync, is_entry, is_open, field, slice, place });
        self.extend();
        Ok(())
    }

    /// `None` if the parameter sets of the slice have not been seen.
    fn slice_header(&self, number: u8, unit: &[u8]) -> R<Option<Slice>> {
        let data = rbsp(&unit[1..unit.len().min(64)]);
        let mut bits = BitReader::new(&data);
        (bits.ue()?, bits.ue()?);
        let parameters = bits.ue()?;
        let Some(sps) = self.belongs.get(&parameters).and_then(|id| self.sequences.get(id)) else { return Ok(None) };
        if sps.separate_colour_plane_flag {
            bits.bits(2)?;
        }
        let number_bits = sps.log2_max_frame_num_minus4.saturating_add(4).min(16);
        let frame = bits.bits(number_bits)?;
        let is_field = !sps.frame_mbs_only_flag && bits.bit()? == 1;
        let field = if is_field { Some(bits.bit()? == 1) } else { None };
        let instant = if number == 5 { Some(bits.ue()?) } else { None };
        let order = match sps.pic_order_cnt_type {
            0 => (bits.bits(sps.log2_max_pic_order_cnt_lsb_minus4.saturating_add(4).min(16))?, 0),
            1 if !sps.delta_pic_order_always_zero_flag => (0, bits.se()?),
            _ => (0, 0),
        };
        Ok(Some(Slice { parameters, number: frame, field, is_reference: unit[0] & 0x60 != 0, instant, order }))
    }

    /// Give the times of the pictures to those that are shown at them.
    fn arrange(&mut self) {
        let mut shown = Vec::from_iter(0..self.pictures.len());
        shown.sort_by_key(|&number| self.pictures[number].place);
        let times = self.pictures.iter().map(|picture| picture.time).collect::<Vec<_>>();
        for (number, time) in shown.into_iter().zip(times) {
            self.pictures[number].time = time;
        }
    }

    pub fn finish(mut self) -> R<Video> {
        if self.order.is_some() {
            self.arrange();
        }
        let Some((size, aspect)) = self.shown.filter(|_| !self.pictures.is_empty()) else {
            return Err(not_supported(&format!("the stream has {} pictures and no parameter sets for them", self.pictures.len())));
        };
        let Some(start) = self.pictures.iter().position(|picture| picture.is_entry) else {
            return Err(not_supported(&format!("a decoder can begin with none of the {} pictures of the stream", self.pictures.len())));
        };
        let first = &self.pictures[start];
        let is_early = |picture: &Coded| first.is_open && is_before(picture.time, first.time);
        // Later pictures of H.264 may count those of them to which others refer.
        let can_go = |picture: &Coded| self.codec == Codec::Hevc || picture.slice.is_some_and(|slice| !slice.is_reference);
        let early = self.pictures[start + 1..].iter().filter(|picture| is_early(picture));
        let is_hidden = !early.clone().all(can_go);
        let skipped = start + if is_hidden { 0 } else { early.count() };
        let mut left_out = Vec::from_iter(beginning(skipped));
        if self.other_views {
            left_out.push("the second view or further layers of the pictures".to_string());
        }
        let (mut units, mut pictures, mut length) = (Vec::new(), Vec::new(), 0);
        for picture in self.pictures[start..].iter().filter(|picture| is_hidden || !is_early(picture)) {
            let offset = length;
            for unit in &self.units[picture.first..picture.first + picture.count] {
                if !unit.is_set || self.is_changed {
                    units.push((length, unit.at));
                    length += 4 + unit.size as u64;
                }
            }
            let size = u32::try_from(length - offset).map_err(|_| not_supported("a picture is too long"))?;
            pictures.push(Picture { offset, size, time: picture.time.ok_or_else(no_time)?, sync: picture.sync });
        }
        let hidden = first.time.filter(|_| is_hidden);
        let (typ, config) = self.config()?;
        let pixel = aspect.filter(|&(across, down)| across != down && across > 0 && down > 0).map(|(a, d)| (a as u32, d as u32));
        let (entry, size) = entry(typ, &config, size, pixel)?;
        Ok(Video { entry, size, pictures, last: None, usual: self.usual, hidden, arranged: Some(Arrangement { units, length }), left_out })
    }

    /// The type of the sample entry, and the box with the parameter sets.
    fn config(&self) -> R<(&'static [u8; 4], Vec<u8>)> {
        let of = |number: u8| self.sets.iter().filter(move |set| set.0 .0 == number).map(|set| &set.1[..]).collect::<Vec<_>>();
        let listed = |sets: &[&[u8]]| {
            let with_length = |set: &&[u8]| Some([&u16::try_from(set.len()).ok()?.to_be_bytes(), *set].concat());
            let all = sets.iter().map(with_length).collect::<Option<Vec<_>>>();
            all.map(|all| all.concat()).ok_or_else(|| not_supported("a parameter set is too long"))
        };
        if self.codec == Codec::H264 {
            let (sps, pps) = (of(7), of(8));
            let (Some(first), true) = (sps.first().and_then(|set| set.get(1..4)), !pps.is_empty()) else {
                return Err(invalid("the stream lacks a parameter set"));
            };
            if sps.len() > 31 || pps.len() > 255 {
                return Err(not_supported("the stream has more parameter sets than a movie can state"));
            }
            // Its reader was called for each of them.
            let Some(stated) = self.sequences.values().next() else { return Err(invalid("the stream lacks a parameter set")) };
            let depths = [stated.bit_depth_luma_minus8, stated.bit_depth_chroma_minus8].map(|depth| 0xF8 | depth as u8 & 7);
            let high = if matches!(first[0], 66 | 77 | 88) { Vec::new() } else { vec![0xFC | stated.chroma_format_idc as u8 & 3, depths[0], depths[1], 0] };
            let counts = [0xE0 | sps.len() as u8, pps.len() as u8];
            let config = [&[1][..], first, &[0xFF, counts[0]], &listed(&sps)?, &[counts[1]], &listed(&pps)?, &high].concat();
            return Ok((if self.is_changed { b"avc3" } else { b"avc1" }, boxed(b"avcC", &config)?));
        }
        let Some(sps) = of(33).first().map(|set| h265::read_sps(set)).transpose()? else {
            return Err(invalid("the stream lacks a parameter set"));
        };
        let [luma, chroma] = sps.depths.map(|depth| 0xF8 | (depth - 8) as u8);
        let layers = sps.temporal_layers << 3 | (sps.is_nested as u8) << 2 | 3;
        // No parallel decoding, and no frame rate, is stated.
        let mut config = [&[1][..], &sps.profile, &[0xF0, 0, 0xFC, 0xFC | sps.chroma_format as u8, luma, chroma, 0, 0, layers, 3]].concat();
        for number in 32..=34 {
            let sets = of(number);
            if sets.is_empty() {
                return Err(invalid("the stream lacks a parameter set"));
            }
            config.push((!self.is_changed as u8) << 7 | number);
            config.extend((sets.len() as u16).to_be_bytes());
            config.extend(listed(&sets)?);
        }
        Ok((if self.is_changed { b"hev1" } else { b"hvc1" }, boxed(b"hvcC", &config)?))
    }
}

/// `units` of a clock with `scale` ticks in a second, in ticks of 90 kHz.
fn ticks(units: i64, scale: u32) -> Option<i64> {
    let scale = scale as i64;
    (units * 90_000 + scale / 2).checked_div(scale).filter(|&length| length > 0)
}

/// The sample entry of pictures of this stored size, and the size in which they are shown.
fn entry(typ: &[u8; 4], config: &[u8], (width, height): (u32, u32), pixel: Option<(u32, u32)>) -> R<(Vec<u8>, (f64, f64))> {
    let (Ok(stored_width), Ok(stored_height)) = (u16::try_from(width), u16::try_from(height)) else {
        return Err(not_supported("the pictures are larger than a movie can state"));
    };
    let facts = PictureFacts { width: stored_width, height: stored_height, pixel, ..PictureFacts::default() };
    let shown = pixel.map_or(width as f64, |(across, down)| width as f64 * across as f64 / down as f64);
    Ok((new_entries::pictures(typ, config, &facts)?, (shown, height as f64)))
}

/// Whether an SEI unit says that everything from this picture on can be decoded right
/// without what stands in front of it (§D.2.8).
fn recovers(unit: &[u8]) -> bool {
    let data = rbsp(&unit[1..]);
    let mut at = 0;
    // Each message begins with its type and its length, both in steps of 255.
    while at + 2 < data.len() {
        let mut number = || {
            let mut value = 0;
            loop {
                let &byte = data.get(at)?;
                at += 1;
                value += byte as usize;
                if byte < 255 {
                    return Some(value);
                }
            }
        };
        let (Some(kind), Some(length)) = (number(), number()) else { return false };
        if kind == 6 {
            return data.get(at).is_some_and(|byte| byte & 0x80 != 0);
        }
        at += length;
    }
    false
}

// ===================== MPEG-1 and MPEG-2 =====================

struct MpegPicture {
    at: u64,
    end: u64,
    time: Option<i64>,
    /// 1 for I, 2 for P, 3 for B.
    kind: u8,
    reference: u16,
    /// 3 for a frame, 1 and 2 for a field whose other one may follow, 0 for both fields.
    structure: u8,
    /// For how many fields it is shown.
    fields: i64,
    is_closed: bool,
}

/// What a sequence header and its extensions state.
#[derive(Clone, Copy, PartialEq)]
struct Sequence {
    size: (u32, u32),
    aspect: u8,
    /// Frames per second.
    rate: (u32, u32),
    display: Option<(u32, u32)>,
    /// Profile and level. `None` for MPEG-1.
    profile: Option<u8>,
    is_progressive: bool,
}

/// Reads the pictures of MPEG-1 and MPEG-2 (Rec. ITU-T H.262).
#[derive(Default)]
pub struct Mpeg {
    codes: Codes,
    pictures: Vec<MpegPicture>,
    /// Where the headers in front of the next picture begin.
    begins: Option<u64>,
    is_closed: bool,
    in_picture: bool,
    sequence: Option<Sequence>,
    /// The first one, and its headers.
    first: Option<Sequence>,
    config: Vec<u8>,
    is_config_done: bool,
    end: u64,
}

impl Mpeg {
    pub fn read(&mut self, data: &[u8], base: u64, marks: &mut Marks, is_end: bool) -> R<usize> {
        let mut codes = std::mem::take(&mut self.codes);
        let consumed = codes.split(data, base, is_end, |at, unit| self.unit(at, unit, marks));
        self.codes = codes;
        self.end = base + data.len() as u64;
        consumed
    }

    fn unit(&mut self, at: u64, unit: &[u8], marks: &mut Marks) -> R<()> {
        // Slices.
        if matches!(unit.first(), Some(1..=0xAF)) {
            return Ok(());
        }
        // Numbers may end with zeros, which are not in `unit`.
        let unit = &[unit, &[0; 12]].concat()[..];
        let start = at - 3;
        if matches!(unit[0], 0 | 0xB3 | 0xB8) && self.begins.is_none() {
            self.begins = Some(start);
            if let Some(last) = self.pictures.last_mut() {
                last.end = start;
            }
        }
        let bits = |at: usize, count: usize| (at..at + count).fold(0, |value, bit| value << 1 | (unit[1 + bit / 8] >> (7 - bit % 8) & 1) as u32);
        match unit[0] {
            0xB3 => {
                let rate = [(24_000, 1001), (24, 1), (25, 1), (30_000, 1001), (30, 1), (50, 1), (60_000, 1001), (60, 1)];
                let rate = rate.get((bits(28, 4) as usize).wrapping_sub(1)).copied();
                let rate = rate.ok_or_else(|| invalid("a sequence header states a frame rate that does not exist"))?;
                let size = (bits(0, 12), bits(12, 12));
                self.sequence = Some(Sequence { size, aspect: bits(24, 4) as u8, rate, display: None, profile: None, is_progressive: true });
                if !self.is_config_done {
                    self.config = Vec::new();
                }
                // Two matrices can follow, each behind a bit that announces it.
                let first = bits(62, 1) as usize;
                let second = unit.get(8 + 64 * first).map_or(0, |byte| byte & 1) as usize;
                self.keep(unit, 8 + 64 * (first + second));
            }
            0xB5 => match (bits(0, 4), &mut self.sequence) {
                (1, Some(sequence)) => {
                    sequence.profile = Some(bits(4, 8) as u8);
                    sequence.is_progressive = bits(12, 1) == 1;
                    sequence.size.0 |= bits(15, 2) << 12;
                    sequence.size.1 |= bits(17, 2) << 12;
                    sequence.rate = (sequence.rate.0 * (bits(41, 2) + 1), sequence.rate.1 * (bits(43, 5) + 1));
                    self.keep(unit, 6);
                }
                (2, Some(sequence)) => {
                    let at = if bits(7, 1) == 1 { 32 } else { 8 };
                    sequence.display = Some((bits(at, 14), bits(at + 15, 14)));
                    self.keep(unit, if at == 32 { 8 } else { 5 });
                }
                (8, Some(sequence)) if self.in_picture => {
                    let (structure, repeats) = (bits(22, 2) as u8, bits(30, 1) == 1);
                    let (top, is_progressive) = (bits(24, 1) as i64, sequence.is_progressive);
                    if structure == 0 {
                        return Err(invalid("a picture has a structure that does not exist"));
                    }
                    self.structure(structure, match (is_progressive, repeats) {
                        (_, false) => 2,
                        (false, true) => 3,
                        (true, true) => 4 + 2 * top,
                    });
                }
                _ => {}
            },
            0xB8 => self.is_closed = bits(25, 1) == 1,
            0 => {
                self.is_config_done |= self.sequence.is_some();
                if let (Some(sequence), None) = (self.sequence, self.first) {
                    self.first = Some(sequence);
                }
                let shape = |sequence: Sequence| (sequence.size, sequence.aspect, sequence.display);
                if self.sequence.map(shape) != self.first.map(shape) {
                    return Err(not_supported("the size of the pictures changes within the stream"));
                }
                let (reference, kind) = (bits(0, 10) as u16, bits(10, 3) as u8);
                if !matches!(kind, 1..=4) {
                    return Err(invalid("a picture has a type that does not exist"));
                }
                let time = marks.take(start);
                let at = self.begins.take().unwrap_or(start);
                let is_closed = std::mem::take(&mut self.is_closed);
                self.in_picture = true;
                self.pictures.push(MpegPicture { at, end: at, time, kind, reference, structure: 3, fields: 2, is_closed });
            }
            _ => {}
        }
        Ok(())
    }

    /// Keep a header, which has `length` bytes behind its number, as part of what a
    /// decoder needs. Its last ones can be zeros.
    fn keep(&mut self, unit: &[u8], length: usize) {
        if !self.is_config_done {
            self.config.extend([0, 0, 1]);
            self.config.extend(unit.iter().copied().chain(std::iter::repeat(0)).take(1 + length));
        }
    }

    /// Note how the last picture is coded, and join it to the other field of its frame.
    fn structure(&mut self, structure: u8, fields: i64) {
        self.in_picture = false;
        let Some(mut last) = self.pictures.pop() else { return };
        (last.structure, last.fields) = (structure, fields);
        if let Some(before) = self.pictures.last_mut() {
            if before.structure + structure == 3 && before.structure > 0 && before.reference == last.reference {
                (before.structure, before.time) = (0, before.time.or(last.time));
                return;
            }
        }
        self.pictures.push(last);
    }

    pub fn finish(mut self) -> R<Video> {
        let Some(sequence) = self.first else {
            return Err(not_supported("the pictures of a stream have no sequence header, or there are none"));
        };
        let end = self.begins.unwrap_or(self.end);
        if let Some(last) = self.pictures.last_mut() {
            last.end = end;
        }
        self.fill_times(sequence.rate)?;
        let Some(start) = self.pictures.iter().position(|picture| picture.kind == 1) else {
            return Err(not_supported(&format!("a decoder can begin with none of the {} pictures of the stream", self.pictures.len())));
        };
        let first = &self.pictures[start];
        // Nothing refers to B pictures, so that they can go.
        let is_early = |picture: &MpegPicture| !first.is_closed && picture.kind == 3 && is_before(picture.time, first.time);
        let (early, kept): (Vec<_>, Vec<_>) = self.pictures[start..].iter().partition(|picture| is_early(picture));
        let left_out = Vec::from_iter(beginning(start + early.len()));
        let pictures = kept.into_iter().map(|picture| {
            let size = u32::try_from(picture.end - picture.at).map_err(|_| not_supported("a picture is too long"))?;
            Ok(Picture { offset: picture.at, size, time: picture.time.ok_or_else(no_time)?, sync: picture.kind == 1 })
        });
        let pictures = pictures.collect::<R<Vec<_>>>()?;
        let latest = self.pictures.iter().max_by_key(|picture| picture.time);
        let last = latest.map(|picture| fields(picture.fields, sequence.rate));

        let object = match sequence.profile.map(|profile| (profile >> 7, profile >> 4 & 7)) {
            None => 0x6A,
            Some((0, 5)) => 0x60,
            Some((0, 4)) => 0x61,
            Some((0, 3)) => 0x62,
            Some((0, 2)) => 0x63,
            Some((0, 1)) => 0x64,
            _ => 0x65,
        };
        // The shape of the whole picture, or of the part of it that is meant for the screen.
        let (width, height) = sequence.display.filter(|size| size.0 > 0 && size.1 > 0).unwrap_or(sequence.size);
        let screen = match (sequence.profile, sequence.aspect) {
            (_, 1) => None,
            (Some(_), 2) => Some((4, 3)),
            (Some(_), 3) => Some((16, 9)),
            (Some(_), 4) => Some((221, 100)),
            (Some(_), _) => return Err(invalid("a sequence header states a shape that does not exist")),
            // The numbers of MPEG-1 have another meaning.
            (None, _) => return Err(not_supported("the samples of MPEG-1 pictures are no squares")),
        };
        if sequence.size.0 == 0 || sequence.size.1 == 0 {
            return Err(invalid("a sequence header states no size"));
        }
        let pixel = screen.map(|(across, down)| reduced(across * height, down * width)).filter(|pixel| pixel.0 != pixel.1);
        let config = new_entries::esds(object, false, &self.config)?;
        let (entry, size) = entry(b"mp4v", &config, sequence.size, pixel)?;
        Ok(Video { entry, size, pictures, last, usual: Some(fields(2, sequence.rate)), hidden: None, arranged: None, left_out })
    }

    /// Give a time to the pictures that state none: each is shown when the one in front of
    /// it has been shown for as many fields as it says.
    fn fill_times(&mut self, rate: (u32, u32)) -> R<()> {
        if self.pictures.iter().all(|picture| picture.time.is_some()) {
            return Ok(());
        }
        // I and P pictures are shown when the next of them is decoded.
        let (mut order, mut held) = (Vec::new(), None);
        for (index, picture) in self.pictures.iter().enumerate() {
            match picture.kind {
                3 => order.push(index),
                _ => order.extend(held.replace(index)),
            }
        }
        order.extend(held);
        let Some(known) = order.iter().position(|&index| self.pictures[index].time.is_some()) else { return Err(no_time()) };
        let (mut from, mut passed) = (self.pictures[order[known]].time.unwrap_or(0), 0);
        for &index in order[..known].iter().rev() {
            passed += self.pictures[index].fields;
            self.pictures[index].time = Some(from - fields(passed, rate));
        }
        passed = 0;
        for &index in &order[known..] {
            match self.pictures[index].time {
                Some(time) => (from, passed) = (time, 0),
                None => self.pictures[index].time = Some(from + fields(passed, rate)),
            }
            passed += self.pictures[index].fields;
        }
        Ok(())
    }
}

/// So many fields in ticks of 90 kHz, rounded.
fn fields(count: i64, rate: (u32, u32)) -> i64 {
    let (number, divisor) = (count as i128 * 45_000 * rate.1 as i128, rate.0 as i128);
    ((2 * number + divisor) / (2 * divisor)) as i64
}

fn reduced(a: u32, b: u32) -> (u32, u32) {
    let (mut x, mut y) = (a, b);
    while y > 0 {
        (x, y) = (y, x % y);
    }
    (a / x.max(1), b / x.max(1))
}
