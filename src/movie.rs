//! What an MP4 or MOV file contains: its tracks, their samples, and the time
//! at which each sample is played. The rules are those of the movie model
//! specification, §3 and §4. A file gives the same model whether its samples
//! are described in the sample tables or in movie fragments.

use crate::decimal::Dec;
use crate::elementary;
use crate::edit_list::{read_edit_list, Edit, NORMAL_RATE};
use crate::gapless;
use crate::input::{Input, Source};
use crate::{adpcm_file, avi_file, flac_file, flv_file, images, matroska, mpeg_ps_file, mxf_file, ogg_file, pcm_files_file, raw_sound, transport};
use crate::mp3;
use crate::mpeg_audio;
use crate::mux::foreign::Foreign;
use crate::sample_entry::{self, Description};
use crate::{box_lengths, corrupt, parse_boxes_full, unsupported, BadBox, BoxFull, PErr, R};
use std::ops::Range;

/// The boxes with which a file of this format can begin.
const TOP_LEVEL: [&[u8; 4]; 12] = [
    b"ftyp", b"styp", b"moov", b"moof", b"mdat", b"sidx", b"free", b"skip", b"wide", b"pnot", b"uuid", b"meta",
];

/// No recording is longer than this, in seconds (about 35,000 years).
const LONGEST: i128 = 1 << 40;

/// The greatest time that a file can state in units of `timescale`. The limit
/// keeps the arithmetic with crafted times within the integers it uses.
fn latest(timescale: u32) -> i128 {
    (LONGEST * timescale as i128).min(1 << 61)
}

// ===================== Reading fields =====================

pub(crate) fn u16_at(d: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(d.get(at..at + 2)?.try_into().ok()?))
}

pub(crate) fn u32_at(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(at..at + 4)?.try_into().ok()?))
}

pub(crate) fn u64_at(d: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(d.get(at..at + 8)?.try_into().ok()?))
}

/// The type of a box or codec as text. QuickTime uses types that start with
/// the byte A9, the copyright sign.
pub(crate) fn text(typ: &[u8; 4]) -> String {
    let char = |&b: &u8| if b < 0x20 || (0x7F..0xA0).contains(&b) { '\u{FFFD}' } else { b as char };
    typ.iter().map(char).collect()
}

/// The type of the box `b` of `d`, with what tells it apart from others of
/// the same type.
pub(crate) fn name(d: &[u8], b: &BoxFull) -> String {
    let (typ, body) = (text(&b.typ), body(d, b));
    match (&b.typ, body) {
        (b"uuid", id) if id.len() >= 16 => {
            let id: String = id[..16].iter().map(|b| format!("{b:02x}")).collect();
            format!("{typ}({id})")
        }
        // Behind version and flags: the type of the grouping.
        (b"sgpd" | b"sbgp", &[_, _, _, _, a, b, c, d, ..]) => format!("{typ}({})", text(&[a, b, c, d])),
        (b"----", _) => match gapless::item_name(d, b) {
            Some(own) => format!("{typ}({})", String::from_utf8_lossy(own)),
            None => typ,
        },
        _ => typ,
    }
}

pub(crate) fn find<'a>(boxes: &'a [BoxFull], typ: &[u8; 4]) -> Option<&'a BoxFull> {
    boxes.iter().find(|b| &b.typ == typ)
}

/// The content of the box `b` of `d`.
pub(crate) fn body<'a>(d: &'a [u8], b: &BoxFull) -> &'a [u8] {
    &d[b.body_start..b.end]
}

fn required<'a>(boxes: &'a [BoxFull], typ: &[u8; 4]) -> R<&'a BoxFull> {
    find(boxes, typ).ok_or_else(|| missing(&text(typ)))
}

fn missing(what: &str) -> PErr {
    corrupt("missing_required_box", &format!("the required box {what} is missing"))
}

fn invalid(message: String) -> PErr {
    corrupt("invalid_header", &message)
}

fn cut_short(what: &str) -> PErr {
    corrupt("truncated", &format!("{what} ends inside its fields"))
}

/// The entries of a table: version and flags, the number of entries, and the
/// entries of `width` bytes each.
fn rows<'a>(d: &'a [u8], b: &BoxFull, width: usize) -> R<std::slice::ChunksExact<'a, u8>> {
    let body = body(d, b);
    u32_at(body, 4)
        .and_then(|count| body[8..].get(..(count as usize).checked_mul(width)?))
        .map(|entries| entries.chunks_exact(width))
        .ok_or_else(|| cut_short(&text(&b.typ)))
}

/// The two 32-bit fields of a table entry.
fn pair(row: &[u8]) -> (u32, u32) {
    let field = |at: usize| u32::from_be_bytes([row[at], row[at + 1], row[at + 2], row[at + 3]]);
    (field(0), field(4))
}

/// Reads the fields of a box one after another.
struct Fields<'a> {
    d: &'a [u8],
    at: usize,
    name: &'static str,
}

impl Fields<'_> {
    fn u32(&mut self) -> R<u32> {
        let value = u32_at(self.d, self.at).ok_or_else(|| cut_short(self.name))?;
        self.at += 4;
        Ok(value)
    }

    fn u64(&mut self) -> R<u64> {
        let value = u64_at(self.d, self.at).ok_or_else(|| cut_short(self.name))?;
        self.at += 8;
        Ok(value)
    }

    /// The next field if the flag for it is set.
    fn optional(&mut self, set: bool) -> R<Option<u32>> {
        set.then(|| self.u32()).transpose()
    }
}

// ===================== Samples =====================

/// Values of consecutive samples. Equal values in a row are stored once, with
/// their number.
#[derive(Debug, Clone, PartialEq)]
pub struct Runs<T>(Vec<(u32, T)>);

impl<T> Default for Runs<T> {
    fn default() -> Self {
        Runs(Vec::new())
    }
}

impl<T: Copy + PartialEq> Runs<T> {
    pub fn push(&mut self, count: u32, value: T) {
        if count == 0 {
            return;
        }
        if let Some(last) = self.0.last_mut() {
            if let (true, Some(sum)) = (last.1 == value, last.0.checked_add(count)) {
                last.0 = sum;
                return;
            }
        }
        self.0.push((count, value));
    }

    /// The runs as (number of samples, value).
    pub fn runs(&self) -> &[(u32, T)] {
        &self.0
    }

    /// The number of samples.
    pub fn count(&self) -> u64 {
        self.0.iter().map(|r| r.0 as u64).sum()
    }

    /// The values from the sample `index` on.
    pub fn from(&self, index: usize) -> Values<'_, T> {
        let (mut rest, mut left) = (&self.0[..], index);
        while let Some(first) = rest.first().filter(|r| r.0 as usize <= left) {
            left -= first.0 as usize;
            rest = &rest[1..];
        }
        Values { rest, used: left as u32 }
    }

    /// Add the values of the samples `range` of `other`.
    pub fn append(&mut self, other: &Runs<T>, range: &Range<usize>) {
        let mut values = other.from(range.start);
        let mut left = range.len() as u32;
        while let Some((count, value)) = values.run().filter(|_| left > 0) {
            let taken = count.min(left);
            self.push(taken, value);
            values.advance(taken);
            left -= taken;
        }
    }

    /// Compare `count` values from the sample `at` on with those of `other`
    /// from the sample `other_at` on. Returns how many are the same in front
    /// of the first difference, or `None` if there is no difference.
    pub fn difference(
        &self,
        at: usize,
        other: &Runs<T>,
        other_at: usize,
        count: usize,
        same: impl Fn(T, T) -> bool,
    ) -> Option<usize> {
        let (mut a, mut b) = (self.from(at), other.from(other_at));
        let mut left = count;
        while left > 0 {
            match a.run().zip(b.run()) {
                Some(((m, x), (n, y))) if same(x, y) => {
                    let alike = m.min(n).min(left.min(u32::MAX as usize) as u32);
                    a.advance(alike);
                    b.advance(alike);
                    left -= alike as usize;
                }
                _ => return Some(count - left),
            }
        }
        None
    }

    fn replace_last(&mut self, value: T) {
        if let Some(last) = self.0.last_mut() {
            last.0 -= 1;
            if last.0 == 0 {
                self.0.pop();
            }
            self.push(1, value);
        }
    }
}

impl Runs<u32> {
    /// The sum of the values of the samples `range`.
    fn sum(&self, range: Range<usize>) -> u64 {
        self.from(range.start).sum_of(range.len())
    }
}

/// The values of [`Runs`], one per sample.
#[derive(Clone)]
pub struct Values<'a, T> {
    rest: &'a [(u32, T)],
    used: u32,
}

impl<T: Copy> Values<'_, T> {
    /// The next value, and how many times it follows.
    fn run(&self) -> Option<(u32, T)> {
        self.rest.first().map(|&(count, value)| (count - self.used, value))
    }

    /// Skip `count` values, at most those of the current run.
    fn advance(&mut self, count: u32) {
        self.used += count;
        if self.used == self.rest[0].0 {
            self.rest = &self.rest[1..];
            self.used = 0;
        }
    }
}

impl Values<'_, u32> {
    /// The sum of the next `count` values.
    fn sum_of(&mut self, count: usize) -> u64 {
        self.take_within(u64::MAX, count).1
    }

    /// Take values while their sum is not above `limit`, at least one and at
    /// most `most`. Returns their number and sum.
    fn take_within(&mut self, limit: u64, most: usize) -> (usize, u64) {
        let (mut taken, mut sum) = (0, 0u64);
        while let Some((count, value)) = self.run().filter(|_| taken < most) {
            let fitting = (limit - sum.min(limit)).checked_div(value as u64).unwrap_or(u64::MAX);
            let count = fitting.max((taken == 0) as u64).min(count as u64).min((most - taken) as u64) as u32;
            if count == 0 {
                break;
            }
            self.advance(count);
            taken += count as usize;
            sum = sum.saturating_add(count as u64 * value as u64);
        }
        (taken, sum)
    }
}

impl<T: Copy> Iterator for Values<'_, T> {
    type Item = T;

    fn next(&mut self) -> Option<T> {
        let (_, value) = self.run()?;
        self.advance(1);
        Some(value)
    }
}

/// One sample of a track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    /// Where it starts in the file.
    pub offset: u64,
    /// Its length in bytes.
    pub size: u32,
    /// Its decode time, in units of the media timescale.
    pub time: i64,
    pub duration: u32,
    /// Its composition time minus its decode time.
    pub shift: i32,
    /// Whether decoding can begin here.
    pub sync: bool,
    /// Its byte in `sdtp`. 0 if nothing is stated.
    pub depends: u8,
    /// The number of its sample entry, from 0.
    pub entry: u32,
}

impl Sample {
    /// The time at which the media presents it.
    pub fn composition(&self) -> i64 {
        self.time + self.shift as i64
    }
}

/// Consecutive samples that lie next to each other in the file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Chunk {
    pub offset: u64,
    /// The number of its first sample, from 0.
    pub first: usize,
    /// The number of the sample entry of its samples, from 0.
    pub entry: u32,
}

/// Consecutive samples with the same sample entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Batch {
    pub samples: Range<usize>,
    pub entry: u32,
    /// The decode time of the first sample.
    pub time: i64,
    pub bytes: u64,
}

/// When samples are presented, in units of the media timescale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Extent {
    /// When the first one appears.
    pub first: i64,
    /// When the last one appears.
    pub last: i64,
    /// The latest end of a sample.
    pub end: i64,
}

/// The samples of a track in decoding order, as compact as the tables of a
/// file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Samples {
    count: usize,
    /// The decode time of the first sample.
    pub start: i64,
    /// The sum of all durations.
    length: i64,
    size: Runs<u32>,
    duration: Runs<u32>,
    shift: Runs<i32>,
    sync: Runs<bool>,
    depends: Runs<u8>,
    chunks: Vec<Chunk>,
    /// Where the last sample ends in the file.
    end: u64,
}

impl Samples {
    pub fn count(&self) -> usize {
        self.count
    }

    /// The sum of all durations.
    pub fn length(&self) -> i64 {
        self.length
    }

    /// The number of bytes of the samples `range`.
    pub fn bytes(&self, range: Range<usize>) -> u64 {
        self.size.sum(range)
    }

    /// The decode time of the sample `index`. For the number of samples, the
    /// end of the last one.
    pub fn time(&self, index: usize) -> i64 {
        self.start + self.duration.sum(0..index) as i64
    }

    pub fn sizes(&self) -> &Runs<u32> {
        &self.size
    }

    pub fn durations(&self) -> &Runs<u32> {
        &self.duration
    }

    pub fn shifts(&self) -> &Runs<i32> {
        &self.shift
    }

    pub fn syncs(&self) -> &Runs<bool> {
        &self.sync
    }

    pub fn dependencies(&self) -> &Runs<u8> {
        &self.depends
    }

    pub fn chunks(&self) -> &[Chunk] {
        &self.chunks
    }

    /// Where the bytes of the chunks lie in the file.
    pub fn extents(&self) -> impl Iterator<Item = Range<u64>> + '_ {
        let mut size = self.size.from(0);
        (0..self.chunks.len()).map(move |i| {
            let chunk = self.chunks[i];
            let end = self.chunks.get(i + 1).map_or(self.count, |next| next.first);
            chunk.offset..chunk.offset.saturating_add(size.sum_of(end - chunk.first))
        })
    }

    /// The number of the sample entry of each sample.
    pub fn entries(&self) -> Runs<u32> {
        let mut entries = Runs::default();
        for (i, chunk) in self.chunks.iter().enumerate() {
            let end = self.chunks.get(i + 1).map_or(self.count, |next| next.first);
            entries.push((end - chunk.first) as u32, chunk.entry);
        }
        entries
    }

    /// When the samples `range` are presented. `None` if there are none.
    pub fn extent(&self, range: Range<usize>) -> Option<Extent> {
        let (alike, shift) = self.shift.from(range.start).run().filter(|_| !range.is_empty())?;
        if alike as usize >= range.len() {
            // They are presented in decoding order.
            let shift = shift as i64;
            return Some(Extent {
                first: self.time(range.start) + shift,
                last: self.time(range.end - 1) + shift,
                end: self.time(range.end) + shift,
            });
        }
        let start = Extent { first: i64::MAX, last: i64::MIN, end: i64::MIN };
        Some(self.range(range).fold(start, |all, s| Extent {
            first: all.first.min(s.composition()),
            last: all.last.max(s.composition()),
            end: all.end.max(s.composition() + s.duration as i64),
        }))
    }

    /// Divide the samples `range` into batches that last at most `limit` units
    /// of the media timescale.
    pub fn split(&self, range: Range<usize>, limit: u64) -> Vec<Batch> {
        let (entries, mut batches) = (self.entries(), Vec::new());
        let mut entry = entries.from(range.start);
        let mut size = self.size.from(range.start);
        let mut duration = self.duration.from(range.start);
        let (mut at, mut time) = (range.start, self.time(range.start));
        while at < range.end {
            let (same, number) = entry.run().unwrap_or((u32::MAX, 0));
            let (count, length) = duration.take_within(limit, (range.end - at).min(same as usize));
            let samples = at..at + count;
            batches.push(Batch { samples, entry: number, time, bytes: size.sum_of(count) });
            entry.advance(count as u32);
            at += count;
            time += length as i64;
        }
        batches
    }

    pub fn iter(&self) -> Iter<'_> {
        self.range(0..self.count)
    }

    /// Where the samples `range` lie in the file.
    pub fn places(&self, range: Range<usize>) -> Places<'_> {
        let from = range.start;
        let chunk = self.chunks.partition_point(|c| c.first <= from).saturating_sub(1);
        let chunks = &self.chunks[chunk.min(self.chunks.len())..];
        Places {
            index: from,
            end: range.end.min(self.count).max(from),
            offset: chunks.first().map_or(0, |c| c.offset + self.bytes(c.first..from)),
            size: self.size.from(from),
            chunks,
        }
    }

    /// The samples `range`, in decoding order.
    pub fn range(&self, range: Range<usize>) -> Iter<'_> {
        let from = range.start;
        let Places { index, end, offset, size, chunks } = self.places(range);
        Iter {
            index,
            end,
            offset,
            time: self.time(from),
            size,
            duration: self.duration.from(from),
            shift: self.shift.from(from),
            sync: self.sync.from(from),
            depends: self.depends.from(from),
            chunks,
        }
    }

    /// Add `count` samples that lie next to each other. The first one is
    /// `sample`, the others differ from it by their position and time only.
    pub fn push(&mut self, count: u32, sample: &Sample) {
        if count == 0 {
            return;
        }
        if self.chunks.last().map_or(true, |c| c.entry != sample.entry || self.end != sample.offset) {
            self.chunks.push(Chunk { offset: sample.offset, first: self.count, entry: sample.entry });
        }
        self.size.push(count, sample.size);
        self.duration.push(count, sample.duration);
        self.shift.push(count, sample.shift);
        self.sync.push(count, sample.sync);
        self.depends.push(count, sample.depends);
        self.end = sample.offset.saturating_add(count as u64 * sample.size as u64);
        self.count += count as usize;
        self.length = self.length.saturating_add((count as i64).saturating_mul(sample.duration as i64));
    }

    /// Add the samples `range` of `other` without their positions in the file.
    /// The first one lasts `trimmed[0]` units less, and the last one
    /// `trimmed[1]`.
    pub fn append(&mut self, other: &Samples, range: Range<usize>, trimmed: [u32; 2]) {
        let mut duration = Runs::default();
        duration.append(&other.duration, &range);
        if let (Some(first), true) = (duration.from(0).next(), trimmed != [0, 0]) {
            let mut rest = Runs::default();
            rest.push(1, first - trimmed[0]);
            rest.append(&duration, &(1..range.len()));
            if let Some(&(_, last)) = rest.0.last() {
                rest.replace_last(last - trimmed[1]);
            }
            duration = rest;
        }
        self.length += duration.sum(0..range.len()) as i64;
        self.size.append(&other.size, &range);
        self.duration.append(&duration, &(0..range.len()));
        self.shift.append(&other.shift, &range);
        self.sync.append(&other.sync, &range);
        self.depends.append(&other.depends, &range);
        self.count += range.len();
    }

    /// State where the samples lie in the file.
    pub fn place(&mut self, chunks: Vec<Chunk>) {
        self.chunks = chunks;
    }

    /// Give the last sample another duration.
    fn end_with(&mut self, duration: u32) {
        if let Some(&(_, last)) = self.duration.0.last() {
            self.length += duration as i64 - last as i64;
            self.duration.replace_last(duration);
        }
    }

    /// Lengthen the last sample by `by`. `None` if there is no sample, or if
    /// the duration would not fit into its field.
    pub fn lengthen(&mut self, by: i64) -> Option<()> {
        let &(_, last) = self.duration.0.last()?;
        self.end_with(u32::try_from(last as i64 + by).ok()?);
        Some(())
    }

    /// Add `by` to all composition offsets. `None` if one of them would not
    /// fit into its field.
    pub fn delay(&mut self, by: i32) -> Option<()> {
        for run in &mut self.shift.0 {
            run.1 = run.1.checked_add(by)?;
        }
        Some(())
    }

    /// Let the next sample begin at the decode time `time`: the last sample
    /// ends there.
    fn resume(&mut self, time: i64) -> R<()> {
        let Some(&(_, last)) = self.duration.0.last() else {
            self.start = time;
            return Ok(());
        };
        let duration = last as i64 + time - (self.start + self.length);
        if duration < 0 {
            return Err(invalid(format!(
                "a movie fragment begins at the decode time {time}, before the sample in front of it"
            )));
        }
        let duration = u32::try_from(duration).map_err(|_| {
            unsupported(
                "unsupported_format",
                "the recording pauses for longer than the duration of a sample can state",
            )
        })?;
        self.end_with(duration);
        Ok(())
    }

    /// The samples that last for some time.
    fn stretches(&self) -> Vec<Stretch> {
        let (mut stretches, mut first, mut time) = (Vec::new(), 0, self.start);
        for &(count, duration) in &self.duration.0 {
            if duration > 0 {
                stretches.push(Stretch { first, time, count, duration });
            }
            first += count as usize;
            time += count as i64 * duration as i64;
        }
        stretches
    }

    /// The ranges of consecutive sync samples.
    pub fn sync_points(&self) -> SyncPoints {
        let (mut ranges, mut at) = (Vec::new(), 0);
        for &(count, sync) in &self.sync.0 {
            if sync {
                ranges.push(at..at + count as usize);
            }
            at += count as usize;
        }
        SyncPoints(ranges)
    }
}

/// The samples of a track with which decoding can begin.
pub struct SyncPoints(Vec<Range<usize>>);

impl SyncPoints {
    /// The last sync sample that is not behind the sample `index`.
    pub fn before(&self, index: usize) -> Option<usize> {
        let ranges = self.0.partition_point(|r| r.start <= index);
        Some(index.min(self.0[..ranges].last()?.end - 1))
    }

    pub fn contains(&self, index: usize) -> bool {
        self.before(index) == Some(index)
    }
}

/// Samples of a track that lie next to each other in the file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Row {
    pub offset: u64,
    pub count: usize,
    pub bytes: u64,
}

/// Where consecutive samples of a track lie in the file.
#[derive(Clone)]
pub struct Places<'a> {
    index: usize,
    end: usize,
    offset: u64,
    size: Values<'a, u32>,
    chunks: &'a [Chunk],
}

impl<'a> Places<'a> {
    /// The sizes of the samples that follow.
    pub fn sizes(&self) -> Values<'a, u32> {
        self.size.clone()
    }

    /// The next samples that lie next to each other, at most `most` with
    /// together at most `limit` bytes, but at least one. Samples without bytes
    /// always fit. `None` at the end.
    pub fn next_row(&mut self, limit: u64, most: usize) -> Option<Row> {
        let end = self.index + most.min(self.end - self.index);
        let mut row = Row { offset: self.offset, count: 0, bytes: 0 };
        while self.index < end {
            let next = self.chunks.get(1);
            if let Some(next) = next.filter(|c| c.first <= self.index) {
                self.offset = next.offset;
                self.chunks = &self.chunks[1..];
                continue;
            }
            if row.count == 0 {
                row.offset = self.offset;
            }
            let (_, size) = self.size.run()?;
            let is_full = size > 0 && row.bytes + size as u64 > limit;
            if row.count > 0 && (self.offset != row.offset + row.bytes || is_full) {
                break;
            }
            let chunk_end = next.map_or(end, |c| c.first.min(end));
            let (count, bytes) = self.size.take_within(limit - row.bytes.min(limit), chunk_end - self.index);
            self.index += count;
            self.offset += bytes;
            row.count += count;
            row.bytes += bytes;
        }
        Some(row).filter(|row| row.count > 0)
    }
}

/// The samples of a track in decoding order.
#[derive(Clone)]
pub struct Iter<'a> {
    index: usize,
    end: usize,
    offset: u64,
    time: i64,
    size: Values<'a, u32>,
    duration: Values<'a, u32>,
    shift: Values<'a, i32>,
    sync: Values<'a, bool>,
    depends: Values<'a, u8>,
    chunks: &'a [Chunk],
}

impl Iterator for Iter<'_> {
    type Item = Sample;

    fn next(&mut self) -> Option<Sample> {
        if self.index >= self.end {
            return None;
        }
        while let Some(next) = self.chunks.get(1).filter(|c| c.first <= self.index) {
            self.offset = next.offset;
            self.chunks = &self.chunks[1..];
        }
        let sample = Sample {
            offset: self.offset,
            size: self.size.next()?,
            time: self.time,
            duration: self.duration.next()?,
            shift: self.shift.next()?,
            sync: self.sync.next()?,
            depends: self.depends.next()?,
            entry: self.chunks.first().map_or(0, |c| c.entry),
        };
        self.index += 1;
        self.offset += sample.size as u64;
        self.time += sample.duration as i64;
        Some(sample)
    }
}

// ===================== Files, movies and tracks =====================

/// A box at the top level of a file, with its positions in the file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FileBox {
    pub typ: [u8; 4],
    pub start: u64,
    pub body: u64,
    pub end: u64,
}

/// The assignment of the samples of a track to the descriptions of a sample
/// group.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub typ: [u8; 4],
    /// The grouping type parameter, if the box states one.
    pub parameter: Option<u32>,
    /// The number of the description per sample, from 1. 0 means none.
    pub descriptions: Runs<u32>,
}

/// An opened file and the model of its content.
pub struct Movie {
    input: Input,
    pub len: u64,
    /// The boxes of the top level, in the order of the file.
    pub boxes: Vec<FileBox>,
    /// The `moov` box with its header.
    pub moov: Vec<u8>,
    /// The boxes in `moov`, with their positions in [`Movie::moov`].
    pub children: Vec<BoxFull>,
    pub timescale: u32,
    pub tracks: Vec<Track>,
    /// Whether the file describes samples in movie fragments.
    pub fragmented: bool,
    /// The start time of a recording that does not start at 0, in ticks of
    /// `clock`.
    pub start: i128,
    pub clock: Clock,
    /// Paths of the boxes that say something about samples and that the model
    /// does not contain, with the number of the track.
    pub ignored: Vec<(Option<usize>, String)>,
    /// What is to be said about the file if it has another format. Then `len` and
    /// all positions are those of the movie that stands for it.
    pub foreign: Option<Foreign>,
}

pub struct Track {
    /// By which number messages name it, from 0. For a movie that is put together in
    /// memory, this is the number in the file that it comes from.
    pub number: usize,
    pub id: u32,
    pub handler: [u8; 4],
    /// `video`, `audio`, `subtitle` or `data`.
    pub kind: &'static str,
    /// What the first sample entry states.
    pub codec: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub sample_rate: Option<u32>,
    pub channels: Option<u32>,
    pub timescale: u32,
    /// The entries of the edit list. `None` if the track has none.
    pub edits: Option<Vec<Edit>>,
    /// The part of the media that is the recording according to `iTunSMPB`, in
    /// units of `timescale`. `None` if the file has no such item, or if it
    /// does not decide what the movie plays.
    pub recording: Option<Range<i64>>,
    pub samples: Samples,
    /// Whether the tables of the file count the frames of sound, while each
    /// sample here is a packet of several frames.
    pub counts_frames: bool,
    /// Whether the file states for samples of the track how many samples in
    /// front of them a decoder needs (sample groups of the type `roll`).
    pub has_roll: bool,
    pub groups: Vec<Group>,
    pub stsd_version: u8,
    /// The sample entries: their type and position in [`Movie::moov`].
    pub entries: Vec<([u8; 4], Range<usize>)>,
    /// The boxes in `trak`, `mdia`, `minf` and `stbl`, with their positions in
    /// [`Movie::moov`].
    pub trak: Vec<BoxFull>,
    pub mdia: Vec<BoxFull>,
    pub minf: Vec<BoxFull>,
    pub stbl: Vec<BoxFull>,
}

/// What `trex` and `tfhd` state for samples whose run does not state it.
#[derive(Default, Clone, Copy)]
struct Defaults {
    entry: Option<u32>,
    duration: Option<u32>,
    size: Option<u32>,
    flags: Option<u32>,
}

/// The type of the box at `at`, and the lengths of its header and of the box.
/// There are at least 8 bytes.
fn box_header<S: Source + ?Sized>(source: &S, at: u64) -> R<([u8; 4], Result<(u64, u64), BadBox>)> {
    let left = source.length() - at;
    let d = source.bytes(at, 16)?;
    let large = u64_at(&d, 8);
    let typ = d.get(4..8).and_then(|typ| typ.try_into().ok()).unwrap_or_default();
    Ok((typ, u32_at(&d, 0).ok_or(BadBox::CutShort).and_then(|size| box_lengths(size, large, left))))
}

/// Reads another format as if it was a movie of this one.
type Reader = fn(Input) -> R<(Input, Foreign)>;

/// The reader for `source`, if it is in one of the formats that have one.
fn reader_of<S: Source + ?Sized>(source: &S) -> R<Option<Reader>> {
    Ok(Some(match () {
        _ if matroska::is_matroska(source)? => matroska::read,
        _ if flac_file::is_flac(source)? => flac_file::read,
        _ if avi_file::is_avi(source)? => avi_file::read,
        _ if flv_file::is_flv(source)? => flv_file::read,
        _ if ogg_file::is_ogg(source)? => ogg_file::read,
        _ if mxf_file::is_mxf(source)? => mxf_file::read,
        _ if adpcm_file::is_adpcm(source)? => adpcm_file::read,
        _ if pcm_files_file::is_pcm_files(source)? => pcm_files_file::read,
        _ if mpeg_ps_file::is_mpeg_ps(source)? => mpeg_ps_file::read,
        _ if transport::is_transport(source)? => transport::read,
        _ if raw_sound::is_raw_sound(source)? => raw_sound::read,
        _ if images::is_image(source)? => images::read,
        _ if elementary::pictures_of(source)?.is_some() => elementary::read_pictures,
        _ => return Ok(None),
    }))
}

/// Whether one of the first eight boxes has a type of this format, or a reader knows it.
pub fn is_recognized<S: Source + ?Sized>(source: &S) -> R<bool> {
    Ok(has_boxes(source)? || reader_of(source)?.is_some())
}

fn has_boxes<S: Source + ?Sized>(source: &S) -> R<bool> {
    // A JP2 file consists of boxes as well.
    if images::is_jpeg2000(&source.bytes(0, 24)?) {
        return Ok(false);
    }
    let mut at = 0;
    for _ in 0..8 {
        if source.length() - at < 8 {
            break;
        }
        match box_header(source, at)? {
            (typ, _) if TOP_LEVEL.contains(&&typ) => return Ok(true),
            (_, Ok((_, whole))) => at += whole,
            _ => break,
        }
    }
    Ok(false)
}

fn top_level(input: &Input) -> R<Vec<FileBox>> {
    if !has_boxes(input)? {
        return Err(unsupported("unsupported_format", "unsupported or unrecognized media format"));
    }
    let (mut boxes, mut at) = (Vec::new(), 0);
    while input.length() - at >= 8 {
        let (typ, lengths) = box_header(input, at)?;
        let (header, whole) = lengths.map_err(|bad| match bad {
            BadBox::CutShort => corrupt("truncated", "the file ends inside the header of a box"),
            BadBox::TooShort => corrupt("invalid_header", "invalid box size"),
            BadBox::TooLong => corrupt("truncated", "box runs past end of range"),
        })?;
        boxes.push(FileBox { typ, start: at, body: at + header, end: at + whole });
        at += whole;
    }
    Ok(boxes)
}

fn kind(handler: &[u8; 4]) -> &'static str {
    match handler {
        b"vide" => "video",
        b"soun" => "audio",
        b"text" | b"subt" | b"sbtl" => "subtitle",
        _ => "data",
    }
}

/// The nine numbers of a transformation matrix at `at`: a, b, u, c, d, v, x, y
/// and w. The last column has 30 fractional bits, the others have 16.
fn matrix(d: &[u8], at: usize) -> Option<[f64; 9]> {
    let mut matrix = [0.0; 9];
    for (i, value) in matrix.iter_mut().enumerate() {
        *value = fixed(d, at + 4 * i, if i % 3 == 2 { 30 } else { 16 })?;
    }
    Some(matrix)
}

fn fixed(d: &[u8], at: usize, fractional_bits: u32) -> Option<f64> {
    u32_at(d, at).map(|v| v as i32 as f64 / (1u64 << fractional_bits) as f64)
}

/// The timescale and the position behind it in `mvhd` and `mdhd`.
fn timescale(d: &[u8], b: &BoxFull) -> R<u32> {
    let body = body(d, b);
    let at = if body.first() == Some(&1) { 20 } else { 12 };
    match u32_at(body, at) {
        None => Err(cut_short(&text(&b.typ))),
        Some(0) => Err(invalid(format!("{} states a timescale of 0", text(&b.typ)))),
        Some(value) => Ok(value),
    }
}

impl Movie {
    pub fn open(path: &str) -> R<Movie> {
        Movie::read_input(Input::open(path)?)
    }

    /// Refuses a file with a single picture, because nearly everybody needs times.
    pub fn read_input(input: Input) -> R<Movie> {
        let movie = Movie::read_any(input)?;
        if movie.is_still() { Err(images::refused()) } else { Ok(movie) }
    }

    /// Whether it is a single picture. Its duration then means nothing.
    pub fn is_still(&self) -> bool {
        self.foreign.as_ref().is_some_and(|foreign| matches!(foreign.format, "jpeg" | "png" | "gif" | "webp" | "jpeg2000") || crate::image_formats::Format::named(foreign.format).is_some())
            && self.tracks.iter().all(|track| track.samples.count() == 1)
    }

    /// The same, also for a file with a single picture.
    pub fn read_any(input: Input) -> R<Movie> {
        let reader = if has_boxes(&input)? { None } else { reader_of(&input)? };
        match reader {
            Some(reader) => Movie::of_foreign(reader(input)?),
            None => Movie::read_boxes(input),
        }
    }

    fn of_foreign((input, foreign): (Input, Foreign)) -> R<Movie> {
        Ok(Movie { foreign: Some(foreign), ..Movie::read_boxes(input)? })
    }

    /// Read a bare stream of pictures, for which the caller states how many there are per
    /// second, as a fraction.
    pub fn open_with_rate(path: &str, rate: (u32, u32)) -> R<Movie> {
        let input = Input::open(path)?;
        let Some(format) = elementary::pictures_of(&input)? else {
            let message = format!("--input-rate is for bare streams of pictures, which have no times; {path} is none");
            return Err(PErr::new("invalid_argument", "invalid_request", message));
        };
        let (above, below) = rate;
        if below == 0 || above as u64 * 1000 < below as u64 || above as u64 > below as u64 * 1000 {
            return Err(PErr::new("invalid_argument", "invalid_range", "--input-rate can be 1/1000 to 1000 pictures per second"));
        }
        // What the stream says itself is not overruled.
        match elementary::read(input.clone(), format, None) {
            Ok(_) => {
                let message = format!("--input-rate is for streams that do not state their times, but {path} states them");
                Err(PErr::new("invalid_argument", "invalid_request", message))
            }
            Err(e) if e.category == "unsupported_format" => Movie::of_foreign(elementary::read(input, format, Some(rate))?),
            Err(e) => Err(e),
        }
    }

    /// Read a file that is nothing but frames of MPEG audio. `read_any` does not do that,
    /// because the components have a reader of their own for it.
    pub fn open_mpeg_audio(input: Input) -> R<Movie> {
        Movie::of_foreign(elementary::read(input, elementary::Format::Mp3, None)?)
    }

    fn read_boxes(input: Input) -> R<Movie> {
        let len = input.length();
        let boxes = top_level(&input)?;
        let fragments = boxes.iter().filter(|b| &b.typ == b"moof");
        let read = |b: &FileBox| input.bytes(b.start, (b.end - b.start) as usize);

        let mut found = boxes.iter().filter(|b| &b.typ == b"moov");
        let moov = match found.next() {
            Some(b) => read(b)?,
            None if boxes.iter().any(|b| matches!(&b.typ, b"moof" | b"styp" | b"sidx")) => {
                return Err(corrupt(
                    "missing_required_box",
                    "the file is a media segment without its initialization segment (moov)",
                ))
            }
            None if boxes.iter().any(|b| &b.typ == b"meta") => {
                return Err(unsupported("unsupported_format", "the file contains still images (HEIF) and no movie"))
            }
            None => return Err(missing("moov")),
        };
        for other in found {
            if other.end - other.start != moov.len() as u64 || read(other)? != moov {
                return Err(corrupt("invalid_header", "the file contains two different moov boxes"));
            }
        }

        let outer = parse_boxes_full(&moov, 0, moov.len())?;
        let children = parse_boxes_full(&moov, outer[0].body_start, outer[0].end)?;
        if find(&children, b"cmov").is_some() {
            return Err(unsupported("unsupported_format", "the moov box is compressed (cmov)"));
        }
        let movie_timescale = timescale(&moov, required(&children, b"mvhd")?)?;
        let (mut tracks, mut ignored) = (Vec::new(), Vec::new());
        for (index, trak) in children.iter().filter(|b| &b.typ == b"trak").enumerate() {
            let mut unused = Vec::new();
            let track = in_track(index, read_track(&moov, trak, movie_timescale, len, &mut unused))?;
            tracks.push(Track { number: index, ..track });
            let path = |name| (Some(index), format!("moov/trak[{index}]/mdia/minf/stbl/{name}"));
            ignored.extend(unused.into_iter().map(path));
        }

        let extends = find(&children, b"mvex");
        let fragmented = extends.is_some() || fragments.clone().next().is_some();
        let described = tracks.iter().any(|t: &Track| t.samples.count > 0);
        if fragmented {
            let trex = match extends {
                Some(b) => parse_boxes_full(&moov, b.body_start, b.end)?,
                None => Vec::new(),
            };
            let defaults = read_defaults(&moov, &trex, &tracks)?;
            for b in fragments {
                read_fragment(&read(b)?, b.start, &defaults, &mut tracks, len, &mut ignored)?;
            }
        }
        for (index, track) in tracks.iter_mut().enumerate() {
            in_track(index, track.finish(&moov))?;
        }
        ignored.sort();
        ignored.dedup();
        let clock = Clock::new(tracks.iter().map(|t| t.timescale).chain([movie_timescale]));
        let mut movie = Movie {
            input,
            len,
            boxes,
            moov,
            children,
            timescale: movie_timescale,
            tracks,
            fragmented,
            start: 0,
            clock,
            ignored,
            foreign: None,
        };
        // A recording that was joined while it was running, or one that
        // counts from another moment than its start.
        let mut started = movie.tracks.iter().filter(|t| t.samples.count > 0).peekable();
        if fragmented && !described && started.peek().is_some() && started.all(|t| t.samples.start > 0) {
            let first = |i| movie.timeline(i, clock).pieces.first().map(|p| p.start);
            movie.start = (0..movie.tracks.len()).filter_map(first).min().unwrap_or(0);
        }
        if let Some((index, recording)) = movie.find_recording() {
            movie.tracks[index].recording = Some(recording);
        }
        for index in 0..movie.tracks.len() {
            let stated = movie.describe(index, 0)?;
            let track = &mut movie.tracks[index];
            track.codec = stated.codec;
            (track.width, track.height) = (stated.width, stated.height);
            (track.sample_rate, track.channels) = (stated.sample_rate, stated.channels);
        }
        Ok(movie)
    }

    /// The track to which `iTunSMPB` applies, and which part of its media is
    /// the recording.
    fn find_recording(&self) -> Option<(usize, Range<i64>)> {
        let mut sound = (0..self.tracks.len()).filter(|&index| self.tracks[index].kind == "audio");
        // The item does not say which track it is about.
        let index = sound.next().filter(|_| sound.next().is_none())?;
        let track = &self.tracks[index];
        let Extent { first, end, .. } = track.samples.extent(0..track.samples.count)?;
        // An edit list decides on its own, unless it only says that the media
        // is played from its start.
        let begins = self.clock.ticks(first, track.timescale);
        let from_start = matches!(self.timeline(index, self.clock).pieces[..], [piece] if piece.media == begins);
        let is_edited = track.edits.iter().any(|edits| !edits.is_empty());
        if is_edited && (track.has_roll || track.changes_speed()) || !from_start {
            return None;
        }
        Some((index, gapless::find_stated(&self.moov, &self.children)?.within(&(first..end))?))
    }

    /// What the sample entry `entry` of the track `index` states.
    pub fn describe(&self, index: usize, entry: usize) -> R<Description> {
        let track = &self.tracks[index];
        let content = &self.moov[track.entries[entry].1.clone()];
        let mut stated = sample_entry::describe(content, track.stsd_version, track.kind);
        if stated.is_mpeg_audio {
            // Only the frames state the layer. A sample is a frame.
            let first = track.samples.chunks().iter().find(|chunk| chunk.entry as usize == entry);
            let start = first.map_or(Ok(Vec::new()), |chunk| self.input.bytes(chunk.offset, 4))?;
            if let Some(header) = mpeg_audio::Header::read(&start) {
                stated.codec = header.codec().to_string();
                stated.sample_rate = Some(header.sample_rate);
                stated.channels = Some(header.channels as u32);
            }
        }
        Ok(stated)
    }

    /// The bytes of the file.
    pub fn input(&self) -> &Input {
        &self.input
    }

    /// Read the bytes of the file from the position `at` on.
    pub fn read(&self, at: u64, into: &mut [u8]) -> R<()> {
        self.input.read_at(at, into)
    }

    /// The bytes of a box of the top level, with its header.
    pub fn read_box(&self, b: &FileBox) -> R<Vec<u8>> {
        self.input.bytes(b.start, (b.end - b.start) as usize)
    }

    /// The major brand. `None` if the file has no `ftyp`.
    pub fn brand(&self) -> R<Option<[u8; 4]>> {
        let Some(b) = self.boxes.iter().find(|b| &b.typ == b"ftyp" && b.end - b.body >= 4) else {
            return Ok(None);
        };
        let mut brand = [0; 4];
        self.read(b.body, &mut brand)?;
        Ok(Some(brand))
    }

    /// Whether `moov` lies in front of the media data.
    pub fn faststart(&self) -> bool {
        let first = |typ: &[u8; 4]| self.boxes.iter().position(|b| &b.typ == typ);
        match (first(b"moov"), first(b"mdat")) {
            (Some(moov), Some(mdat)) => moov < mdat,
            _ => false,
        }
    }

    /// The number of bytes in the `mdat` boxes.
    pub fn media_bytes(&self) -> u64 {
        self.boxes.iter().filter(|b| &b.typ == b"mdat").map(|b| b.end - b.body).sum()
    }

    /// The name of the format of the file, as ffprobe states it.
    pub fn format_name(&self) -> &'static str {
        self.foreign.as_ref().map_or("mov,mp4,m4a,3gp,3g2,mj2", |foreign| foreign.format)
    }

    /// The number of bytes of the file.
    pub fn file_size(&self) -> u64 {
        self.foreign.as_ref().map_or(self.len, |foreign| foreign.size)
    }

    /// The number of bytes in the `mdat` boxes that belong to no sample.
    pub fn unreferenced_bytes(&self) -> u64 {
        let mut extents: Vec<Range<u64>> = self.tracks.iter().flat_map(|t| t.samples.extents()).collect();
        extents.sort_by_key(|e| e.start);
        let mut used = 0;
        let mut rest = &extents[..];
        for mdat in self.boxes.iter().filter(|b| &b.typ == b"mdat") {
            let mut at = mdat.body;
            while let Some(e) = rest.first().filter(|e| e.start < mdat.end) {
                let from = e.start.max(at);
                let to = e.end.min(mdat.end);
                used += to.saturating_sub(from);
                at = at.max(to);
                if e.end > mdat.end {
                    break;
                }
                rest = &rest[1..];
            }
        }
        self.media_bytes() - used
    }

    /// State that players show the track `index` by default.
    pub fn enable(&mut self, index: usize) {
        // The last of three bytes behind the version.
        let at = find(&self.tracks[index].trak, b"tkhd").map(|b| b.body_start + 3);
        if let Some(flags) = at.and_then(|at| self.moov.get_mut(at)) {
            *flags |= 1;
        }
    }

    /// How the track `index` is placed in the picture: the numbers a, b, u, c,
    /// d, v, x, y and w of the matrix, the width and the height. The matrix is
    /// that of the track, followed by that of the movie.
    pub fn display(&self, index: usize) -> Option<([f64; 9], f64, f64)> {
        let tkhd = body(&self.moov, find(&self.tracks[index].trak, b"tkhd")?);
        let at = if tkhd.first() == Some(&1) { 52 } else { 40 };
        let mut placed = matrix(tkhd, at)?;
        if let Some(movie) = self.matrix() {
            let track = placed;
            for (i, value) in placed.iter_mut().enumerate() {
                let (row, column) = (i / 3 * 3, i % 3);
                *value = (0..3).map(|k| track[row + k] * movie[3 * k + column]).sum();
            }
        }
        Some((placed, fixed(tkhd, at + 36, 16)?, fixed(tkhd, at + 40, 16)?))
    }

    /// The matrix that applies to all tracks, behind their own ones.
    pub fn matrix(&self) -> Option<[f64; 9]> {
        let mvhd = body(&self.moov, find(&self.children, b"mvhd")?);
        matrix(mvhd, if mvhd.first() == Some(&1) { 48 } else { 36 })
    }

    /// The timescales with which the file states times.
    pub fn timescales(&self) -> impl Iterator<Item = u32> + '_ {
        self.tracks.iter().map(|t| t.timescale).chain([self.timescale])
    }

    /// When the movie plays what of the track `index`.
    pub fn timeline(&self, index: usize, clock: Clock) -> Timeline<'_> {
        let track = &self.tracks[index];
        let origin = clock.convert(self.start, self.clock);
        let mut line = Timeline::new(track, self.timescale, origin, clock);
        if let (Some(recording), [piece]) = (&track.recording, &mut line.pieces[..]) {
            // The movie plays the recording when it would play the media.
            let [start, end] = [recording.start, recording.end].map(|units| clock.ticks(units, track.timescale));
            *piece = Piece { start: piece.start, end: piece.end.min(piece.start + end - start), media: start };
        }
        line
    }
}

/// Name the track in the message of an error.
fn in_track<T>(index: usize, result: R<T>) -> R<T> {
    result.map_err(|e| PErr { message: format!("track {index}: {}", e.message), ..e })
}

fn read_track(
    d: &[u8],
    trak: &BoxFull,
    movie_timescale: u32,
    file_len: u64,
    ignored: &mut Vec<String>,
) -> R<Track> {
    let inside = |b: &BoxFull| parse_boxes_full(d, b.body_start, b.end);
    let trak = inside(trak)?;
    let mdia = inside(required(&trak, b"mdia")?)?;
    let minf = inside(required(&mdia, b"minf")?)?;
    let stbl = inside(required(&minf, b"stbl")?)?;

    let tkhd = body(d, required(&trak, b"tkhd")?);
    let id = u32_at(tkhd, if tkhd.first() == Some(&1) { 20 } else { 12 }).ok_or_else(|| cut_short("tkhd"))?;
    let hdlr = body(d, required(&mdia, b"hdlr")?);
    let handler: [u8; 4] = hdlr.get(8..12).and_then(|h| h.try_into().ok()).ok_or_else(|| cut_short("hdlr"))?;
    let timescale = timescale(d, required(&mdia, b"mdhd")?)?;

    let stsd = required(&stbl, b"stsd")?;
    let entries = read_entries(d, stsd)?;
    check_data_references(d, &minf, &entries)?;
    let kind = kind(&handler);
    let stsd_version = d[stsd.body_start];

    let edits = match find(&trak, b"edts") {
        Some(b) => match find(&inside(b)?, b"elst") {
            Some(elst) => Some(read_edit_list(d, elst.body_start, elst.end)?),
            None => None,
        },
        None => None,
    };
    let stated: i128 = edits.iter().flatten().map(|e| e.segment_duration as i128).sum();
    if stated > latest(movie_timescale) || edits.iter().flatten().any(|e| e.media_time as i128 > latest(timescale)) {
        return Err(invalid("the edit list states an impossible time".to_string()));
    }

    let mut counts_frames = false;
    let has_packets = kind == "audio" && stsd_version == 0 && matches!(read_sizes(d, &stbl)?.runs(), [(_, 1)]);
    let samples = if has_packets {
        let mut packets = entries.iter().map(|(typ, at)| packet(typ, &d[at.clone()]));
        let first = packets.next().unwrap_or((1, 1));
        if packets.any(|other| other != first) {
            let message = "the sample entries of the track have different frame sizes";
            return Err(unsupported("unsupported_format", message));
        }
        counts_frames = first.0 > 1;
        // A frame can have less than one byte.
        let most = file_len.saturating_mul(first.0.div_ceil(first.1) as u64);
        in_packets(read_samples(d, &stbl, entries.len(), most)?, first, file_len)?
    } else {
        check_extents(read_samples(d, &stbl, entries.len(), file_len)?, file_len)?
    };
    let mut unused = Vec::new();
    let groups = read_groups(d, &stbl, samples.count, &mut unused)?;
    ignored.extend(unused.iter().map(|typ| format!("sbgp({})", text(typ))));
    if find(&stbl, b"sdtp").map_or(false, |b| b.end - b.body_start != samples.count + 4) {
        ignored.push("sdtp".to_string());
    }
    Ok(Track {
        number: 0,
        id,
        handler,
        kind,
        codec: String::new(),
        width: None,
        height: None,
        sample_rate: None,
        channels: None,
        timescale,
        edits,
        recording: None,
        samples,
        counts_frames,
        has_roll: false,
        groups,
        stsd_version,
        entries,
        trak,
        mdia,
        minf,
        stbl,
    })
}

/// The types of all sample entries and their positions in `d`.
fn read_entries(d: &[u8], stsd: &BoxFull) -> R<Vec<([u8; 4], Range<usize>)>> {
    let count = u32_at(body(d, stsd), 4).ok_or_else(|| cut_short("stsd"))?;
    let (mut entries, mut at) = (Vec::new(), stsd.body_start + 8);
    for _ in 0..count {
        let size = u32_at(&d[..stsd.end], at).unwrap_or(0) as usize;
        if size < 8 || size > stsd.end - at {
            return Err(corrupt("truncated", "stsd ends inside a sample entry"));
        }
        entries.push(([d[at + 4], d[at + 5], d[at + 6], d[at + 7]], at..at + size));
        at += size;
    }
    if entries.is_empty() {
        return Err(corrupt("missing_required_box", "stsd has no sample entries"));
    }
    Ok(entries)
}

/// Refuse sample entries whose samples lie in another file.
fn check_data_references(d: &[u8], minf: &[BoxFull], entries: &[([u8; 4], Range<usize>)]) -> R<()> {
    let Some(dinf) = find(minf, b"dinf") else {
        return Ok(());
    };
    let dinf = parse_boxes_full(d, dinf.body_start, dinf.end)?;
    let Some(dref) = find(&dinf, b"dref").filter(|b| b.end - b.body_start >= 8) else {
        return Ok(());
    };
    let references = parse_boxes_full(d, dref.body_start + 8, dref.end)?;
    for (_, entry) in entries {
        let number = u16_at(&d[entry.clone()], 14).unwrap_or(0) as usize;
        let Some(reference) = number.checked_sub(1).and_then(|i| references.get(i)) else {
            continue;
        };
        let location = body(d, reference);
        let own = location.get(3).map_or(true, |flags| flags & 1 == 1);
        if !own && location[4..].iter().any(|&b| b != 0) {
            return Err(unsupported("external_media_data", "the media data lies in another file"));
        }
    }
    Ok(())
}

// ===================== Sample tables =====================

/// Read the tables of `stbl` that describe samples, which are not more than `most`.
fn read_samples(d: &[u8], stbl: &[BoxFull], entries: usize, most: u64) -> R<Samples> {
    let size = read_sizes(d, stbl)?;
    let count = size.count();
    let same = |what: &[u8; 4], stated: u64| {
        if stated == count {
            return Ok(());
        }
        Err(invalid(format!("{} describes {stated} samples, but there are {count}", text(what))))
    };
    if count > most || count > u32::MAX as u64 {
        return Err(invalid(format!("the track states {count} samples, more than the file can contain")));
    }

    let chunks = read_chunks(d, stbl, count, entries)?;
    if count == 0 {
        // Times of samples that do not exist. ffmpeg 9.1 leaves them in
        // `stts` if all samples are in fragments.
        return Ok(Samples::default());
    }
    let table = |typ: &[u8; 4], width: usize| match find(stbl, typ) {
        Some(b) => rows(d, b, width).map(Some),
        None => Ok(None),
    };

    let mut duration = Runs::default();
    match table(b"stts", 8)? {
        Some(rows) => rows.map(pair).for_each(|(count, value)| duration.push(count, value)),
        None => return Err(missing("stts")),
    }
    same(b"stts", duration.count())?;

    let mut shift = Runs::default();
    for (count, value) in table(b"ctts", 8)?.into_iter().flatten().map(pair) {
        shift.push(count, value as i32);
    }
    if shift.0.is_empty() {
        shift.push(count as u32, 0);
    }
    same(b"ctts", shift.count())?;

    let mut sync = Runs::default();
    match table(b"stss", 4)? {
        Some(rows) => {
            let mut last = 0;
            for row in rows {
                let number = u32_at(row, 0).unwrap_or(0);
                if number <= last || number as u64 > count {
                    return Err(invalid("stss does not list its samples in ascending order".to_string()));
                }
                sync.push(number - last - 1, false);
                sync.push(1, true);
                last = number;
            }
            sync.push(count as u32 - last, false);
        }
        None => sync.push(count as u32, true),
    }

    let mut depends = Runs::default();
    match find(stbl, b"sdtp").map(|b| body(d, b)).filter(|b| b.len() as u64 == count + 4) {
        Some(bytes) => bytes[4..].iter().for_each(|&b| depends.push(1, b)),
        None => depends.push(count as u32, 0),
    }

    let length = duration.0.iter().map(|&(n, value)| n as i128 * value as i128).sum::<i128>();
    let length = i64::try_from(length).map_err(|_| invalid("stts states an impossible length".to_string()))?;
    Ok(Samples {
        count: count as usize,
        start: 0,
        length,
        size,
        duration,
        shift,
        sync,
        depends,
        chunks,
        end: 0,
    })
}

/// Refuse samples that do not lie in the file.
fn check_extents(mut samples: Samples, file_len: u64) -> R<Samples> {
    let mut last = 0;
    for extent in samples.extents() {
        if extent.end > file_len {
            return Err(corrupt("truncated", "the file ends in front of the end of a sample"));
        }
        last = extent.end;
    }
    samples.end = last;
    Ok(samples)
}

fn read_sizes(d: &[u8], stbl: &[BoxFull]) -> R<Runs<u32>> {
    let mut sizes = Runs::default();
    if let Some(b) = find(stbl, b"stsz") {
        let body = body(d, b);
        let (uniform, count) = u32_at(body, 4).zip(u32_at(body, 8)).ok_or_else(|| cut_short("stsz"))?;
        if uniform != 0 {
            sizes.push(count, uniform);
            return Ok(sizes);
        }
        let table = (count as usize).checked_mul(4).and_then(|len| body[12..].get(..len));
        let table = table.ok_or_else(|| cut_short("stsz"))?;
        table.chunks_exact(4).for_each(|row| sizes.push(1, u32_at(row, 0).unwrap_or(0)));
        return Ok(sizes);
    }
    let Some(b) = find(stbl, b"stz2") else {
        return Err(missing("stsz"));
    };
    let body = body(d, b);
    let count = u32_at(body, 8).ok_or_else(|| cut_short("stz2"))? as usize;
    let bits = body[7] as usize;
    if !matches!(bits, 4 | 8 | 16) {
        return Err(invalid(format!("stz2 states sizes of {bits} bits")));
    }
    let table = body[12..].get(..(count * bits).div_ceil(8)).ok_or_else(|| cut_short("stz2"))?;
    for i in 0..count {
        let size = match bits {
            4 => table[i / 2] >> (4 * (1 - i % 2)) & 15,
            8 => table[i],
            _ => {
                sizes.push(1, u16_at(table, 2 * i).unwrap_or(0) as u32);
                continue;
            }
        };
        sizes.push(1, size as u32);
    }
    Ok(sizes)
}

fn read_chunks(d: &[u8], stbl: &[BoxFull], count: u64, entries: usize) -> R<Vec<Chunk>> {
    let offsets: Vec<u64> = match (find(stbl, b"stco"), find(stbl, b"co64")) {
        (Some(b), _) => rows(d, b, 4)?.map(|row| u32_at(row, 0).unwrap_or(0) as u64).collect(),
        (None, Some(b)) => rows(d, b, 8)?.map(|row| u64_at(row, 0).unwrap_or(0)).collect(),
        (None, None) if count > 0 => return Err(missing("stco")),
        (None, None) => Vec::new(),
    };
    let runs: Vec<(u32, u32, u32)> = match find(stbl, b"stsc") {
        Some(b) => rows(d, b, 12)?.map(|row| (pair(row).0, pair(row).1, u32_at(row, 8).unwrap_or(0))).collect(),
        None if count > 0 => return Err(missing("stsc")),
        None => Vec::new(),
    };
    if offsets.is_empty() && count == 0 {
        return Ok(Vec::new());
    }

    let mut chunks = Vec::with_capacity(offsets.len());
    let mut first = 0u64;
    for (i, &(from, samples, entry)) in runs.iter().enumerate() {
        let to = runs.get(i + 1).map_or(offsets.len() as u64 + 1, |next| next.0 as u64);
        if from as u64 != chunks.len() as u64 + 1 || to <= from as u64 || to > offsets.len() as u64 + 1 {
            return Err(invalid("stsc does not list the chunks in ascending order".to_string()));
        }
        if entry == 0 || entry as usize > entries {
            return Err(invalid(format!("stsc names the sample entry {entry}, but there are {entries}")));
        }
        for number in from as u64..to {
            chunks.push(Chunk { offset: offsets[number as usize - 1], first: first as usize, entry: entry - 1 });
            first += samples as u64;
        }
    }
    if first != count {
        return Err(invalid(format!("stsc describes {first} samples, but there are {count}")));
    }
    Ok(chunks)
}

/// How an entry of old QuickTime files stores sound with a constant number of
/// bytes: how many frames form a packet, and the length of the packet.
fn packet(typ: &[u8; 4], entry: &[u8]) -> (u32, u32) {
    let channels = u16_at(entry, 24).unwrap_or(0) as u32;
    let stated = match (u16_at(entry, 16), typ) {
        (Some(1), _) => (u32_at(entry, 36).unwrap_or(0), u32_at(entry, 44).unwrap_or(0)),
        (Some(0), b"sowt" | b"twos" | b"raw " | b"NONE") => {
            (1, channels * (u16_at(entry, 26).unwrap_or(0) as u32).div_ceil(8))
        }
        (Some(0), b"ulaw" | b"alaw") => (1, channels),
        _ => (1, 1),
    };
    match stated {
        (0, _) | (_, 0) => (1, 1),
        stated => stated,
    }
}

/// The samples of a track that counts its frames of sound, each with the size
/// 1. Packets of `bytes` bytes, which hold `frames` frames, take their place.
/// The last one can be used in part.
fn in_packets(samples: Samples, (frames, bytes): (u32, u32), file_len: u64) -> R<Samples> {
    let each = match samples.duration.runs() {
        &[(_, each)] => each.checked_mul(frames).map(|_| each),
        _ => None,
    };
    let Some(each) = each.filter(|_| samples.shift.runs().len() == 1 && samples.sync.runs().len() == 1) else {
        return Err(invalid("frames of sound with the size 1 have different durations".to_string()));
    };
    let mut packets = Samples { length: samples.length, ..Samples::default() };
    for (i, &chunk) in samples.chunks.iter().enumerate() {
        let end = samples.chunks.get(i + 1).map_or(samples.count, |next| next.first);
        let held = (end - chunk.first) as u32;
        let (whole, rest) = (held / frames, held % frames);
        if rest > 0 && end < samples.count {
            return Err(invalid(format!("a chunk ends inside a packet of {frames} frames of sound")));
        }
        packets.chunks.push(Chunk { first: packets.count, ..chunk });
        packets.duration.push(whole, each * frames);
        packets.duration.push((rest > 0) as u32, each * rest);
        packets.count += held.div_ceil(frames) as usize;
    }
    let count = packets.count as u32;
    packets.size.push(count, bytes);
    packets.shift.push(count, samples.shift.runs()[0].1);
    packets.sync.push(count, samples.sync.runs()[0].1);
    packets.depends.push(count, 0);
    check_extents(packets, file_len)
}

/// The assignments of all samples in the `sbgp` boxes of `boxes`, which
/// describe `count` samples. An assignment that describes more samples is not
/// used.
fn read_groups(d: &[u8], boxes: &[BoxFull], count: usize, ignored: &mut Vec<[u8; 4]>) -> R<Vec<Group>> {
    let mut groups = Vec::new();
    for b in boxes.iter().filter(|b| &b.typ == b"sbgp") {
        let mut fields = Fields { d: body(d, b), at: 0, name: "sbgp" };
        let version = fields.u32()? >> 24;
        let typ = fields.u32()?.to_be_bytes();
        let parameter = fields.optional(version == 1)?;
        let mut descriptions = Runs::default();
        for _ in 0..fields.u32()? {
            let samples = fields.u32()?;
            descriptions.push(samples, fields.u32()?);
        }
        // Samples behind the end of the table belong to no description.
        match (count as u64).checked_sub(descriptions.count()) {
            Some(rest) => {
                descriptions.push(rest as u32, 0);
                groups.push(Group { typ, parameter, descriptions });
            }
            None => ignored.push(typ),
        }
    }
    Ok(groups)
}

// ===================== Movie fragments =====================

/// The defaults that `trex` states for each of the tracks.
fn read_defaults(d: &[u8], trex: &[BoxFull], tracks: &[Track]) -> R<Vec<Defaults>> {
    let mut defaults = vec![Defaults::default(); tracks.len()];
    for b in trex.iter().filter(|b| &b.typ == b"trex") {
        let mut fields = Fields { d: body(d, b), at: 4, name: "trex" };
        let id = fields.u32()?;
        let stated = Defaults {
            entry: Some(fields.u32()?),
            duration: Some(fields.u32()?),
            size: Some(fields.u32()?),
            flags: Some(fields.u32()?),
        };
        for (_, slot) in tracks.iter().zip(&mut defaults).filter(|(t, _)| t.id == id) {
            *slot = stated;
        }
    }
    Ok(defaults)
}

/// Add the samples of the fragment `d`, a `moof` box that starts at `start`
/// in the file.
fn read_fragment(
    d: &[u8],
    start: u64,
    defaults: &[Defaults],
    tracks: &mut [Track],
    file_len: u64,
    ignored: &mut Vec<(Option<usize>, String)>,
) -> R<()> {
    let outer = parse_boxes_full(d, 0, d.len())?;
    let children = parse_boxes_full(d, outer[0].body_start, outer[0].end)?;
    let others = children.iter().filter(|b| !matches!(&b.typ, b"mfhd" | b"traf" | b"free" | b"skip"));
    ignored.extend(others.map(|b| (None, format!("moof/{}", name(d, b)))));
    // Where the data of the preceding track fragment ends.
    let mut preceding = None;
    for traf in children.iter().filter(|b| &b.typ == b"traf") {
        let boxes = parse_boxes_full(d, traf.body_start, traf.end)?;
        let mut tfhd = Fields { d: body(d, required(&boxes, b"tfhd")?), at: 0, name: "tfhd" };
        let flags = tfhd.u32()? & 0xFF_FFFF;
        let id = tfhd.u32()?;
        let index = tracks.iter().position(|t| t.id == id);
        let index = index.ok_or_else(|| invalid(format!("a movie fragment names the unknown track {id}")))?;
        let track = &mut tracks[index];

        let base = if flags & 0x1 != 0 {
            tfhd.u64()?
        } else {
            preceding.filter(|_| flags & 0x02_0000 == 0).unwrap_or(start)
        };
        let stated = Defaults {
            entry: tfhd.optional(flags & 0x2 != 0)?,
            duration: tfhd.optional(flags & 0x8 != 0)?,
            size: tfhd.optional(flags & 0x10 != 0)?,
            flags: tfhd.optional(flags & 0x20 != 0)?,
        };
        let movie = &defaults[index];
        let defaults = Defaults {
            entry: stated.entry.or(movie.entry),
            duration: stated.duration.or(movie.duration),
            size: stated.size.or(movie.size),
            flags: stated.flags.or(movie.flags),
        };

        if let Some(b) = find(&boxes, b"tfdt") {
            let mut tfdt = Fields { d: body(d, b), at: 0, name: "tfdt" };
            let time = if tfdt.u32()? >> 24 == 1 { tfdt.u64()? } else { tfdt.u32()? as u64 };
            let time = i64::try_from(time).ok().filter(|&t| t as i128 <= latest(track.timescale));
            let time = time.ok_or_else(|| invalid("tfdt states an impossible time".to_string()))?;
            in_track(index, track.samples.resume(time))?;
        }
        let first = track.samples.count;
        let mut next = base;
        let mut runs = 0;
        for b in boxes.iter().filter(|b| &b.typ == b"trun") {
            next = in_track(index, read_run(body(d, b), base, next, &defaults, track, file_len))?;
            runs += 1;
        }
        preceding = Some(next);
        if flags & 0x01_0000 != 0 && runs == 0 {
            let duration = defaults.duration.ok_or_else(|| missing("trex"))?;
            let end = track.samples.start + track.samples.length;
            in_track(index, track.samples.resume(end + duration as i64))?;
        }
        let unused = track.add_groups(d, &boxes, first)?;
        let known = |b: &&BoxFull| matches!(&b.typ, b"tfhd" | b"tfdt" | b"trun" | b"sbgp" | b"free" | b"skip");
        let others = boxes.iter().filter(|b| !known(b)).map(|b| name(d, b));
        let unused = unused.iter().map(|typ| format!("sbgp({})", text(typ)));
        ignored.extend(others.chain(unused).map(|name| (Some(index), format!("moof/traf[{index}]/{name}"))));
    }
    Ok(())
}

/// Add the samples of a `trun` box. Returns where their data ends.
fn read_run(d: &[u8], base: u64, next: u64, defaults: &Defaults, track: &mut Track, file_len: u64) -> R<u64> {
    let mut trun = Fields { d, at: 0, name: "trun" };
    let flags = trun.u32()?;
    let count = trun.u32()?;
    let offset = match trun.optional(flags & 0x1 != 0)? {
        Some(offset) => base.checked_add_signed(offset as i32 as i64),
        None => Some(next),
    };
    let mut offset = offset.ok_or_else(|| invalid("a run of samples starts in front of the file".to_string()))?;
    let mut first_flags = trun.optional(flags & 0x4 != 0)?;

    let samples = &mut track.samples;
    if samples.count as u64 + count as u64 > file_len.min(u32::MAX as u64) {
        return Err(invalid(format!("a run states {count} samples, more than the file can contain")));
    }
    let entry = defaults.entry.ok_or_else(|| missing("trex"))?;
    if entry == 0 || entry as usize > track.entries.len() {
        return Err(invalid(format!(
            "a movie fragment names the sample entry {entry}, but there are {}",
            track.entries.len()
        )));
    }
    let each = flags & 0xF00;
    let mut left = count;
    while left > 0 {
        let duration = trun.optional(each & 0x100 != 0)?.or(defaults.duration);
        let size = trun.optional(each & 0x200 != 0)?.or(defaults.size);
        let own = trun.optional(each & 0x400 != 0)?;
        // Signed in every version of the box.
        let shift = trun.optional(each & 0x800 != 0)?.unwrap_or(0) as i32;
        let is_first = first_flags.is_some();
        let state = first_flags.take().or(own).or(defaults.flags);
        let sample = Sample {
            offset,
            size: size.ok_or_else(|| missing("trex"))?,
            time: 0,
            duration: duration.ok_or_else(|| missing("trex"))?,
            shift,
            sync: state.ok_or_else(|| missing("trex"))? & 0x01_0000 == 0,
            depends: (state.unwrap_or(0) >> 20) as u8,
            entry: entry - 1,
        };
        // Without fields of their own, all samples of the run are alike.
        let alike = if each == 0 && !is_first { left } else { 1 };
        offset = offset.saturating_add(alike as u64 * sample.size as u64);
        if offset > file_len {
            return Err(corrupt("truncated", "the file ends in front of the end of a sample"));
        }
        samples.push(alike, &sample);
        left -= alike;
    }
    if samples.start as i128 + samples.length as i128 > latest(track.timescale) {
        return Err(invalid("the samples state an impossible length".to_string()));
    }
    Ok(offset)
}

impl Track {
    /// Add the sample groups of a track fragment whose samples start at the
    /// sample `first`. Returns the types of those that cannot be used.
    fn add_groups(&mut self, d: &[u8], boxes: &[BoxFull], first: usize) -> R<Vec<[u8; 4]>> {
        let count = self.samples.count - first;
        let mut unused = Vec::new();
        for new in read_groups(d, boxes, count, &mut unused)? {
            // From 0x10001 on, the numbers mean descriptions in the fragment.
            if new.descriptions.0.iter().any(|r| r.1 > 0x1_0000) {
                unused.push(new.typ);
            }
            let same = |g: &Group| g.typ == new.typ && g.parameter == new.parameter;
            if !self.groups.iter().any(same) {
                let group = Group { typ: new.typ, parameter: new.parameter, descriptions: Runs::default() };
                self.groups.push(group);
            }
            for group in self.groups.iter_mut().filter(|g| same(g)) {
                let missing = first as u64 - group.descriptions.count().min(first as u64);
                group.descriptions.push(missing as u32, 0);
                group.descriptions.append(&new.descriptions, &(0..count));
            }
        }
        Ok(unused)
    }

    /// Check what holds for every track, however its samples are described.
    /// `d` is the `moov` box.
    fn finish(&mut self, d: &[u8]) -> R<()> {
        for group in &mut self.groups {
            let missing = self.samples.count as u64 - group.descriptions.count();
            group.descriptions.push(missing as u32, 0);
        }
        let mut described = self.stbl.iter().filter(|b| &b.typ == b"sgpd").map(|b| body(d, b));
        self.has_roll = described.any(|d| d.get(4..8) == Some(b"roll")) || self.groups.iter().any(|g| &g.typ == b"roll");
        self.groups.retain(|g| g.descriptions.0.iter().all(|r| r.1 <= 0x1_0000));
        if self.samples.start as i128 + self.samples.length as i128 > latest(self.timescale) {
            return Err(invalid("the samples state an impossible length".to_string()));
        }
        Ok(())
    }

    /// Whether the edit list plays a part of the media at another speed.
    pub fn changes_speed(&self) -> bool {
        let mut edits = self.edits.iter().flatten();
        edits.any(|e| e.media_time >= 0 && e.media_rate != NORMAL_RATE)
    }

    /// Whether the last of these pictures has no duration: it appears when their
    /// media ends. A picture stays on the screen then, but sound that lasts for
    /// no time is not heard.
    pub fn ends_with_moment(&self, samples: Range<usize>) -> bool {
        self.kind == "video" && self.samples.extent(samples).is_some_and(|e| e.last == e.end)
    }

    /// Whether a sample that is shown for a part of its time only can state just
    /// this part. That holds for a text, such as a subtitle or a chapter. For a
    /// timecode it counts how much time has passed since the sample began, and
    /// a sample of measured values can contain several of them, spread over its
    /// time.
    pub fn is_divisible(&self) -> bool {
        let is_text = |entry: &([u8; 4], Range<usize>)| matches!(&entry.0, b"tx3g" | b"text" | b"wvtt");
        let stands_alone = !matches!(self.kind, "video" | "audio") && self.entries.iter().all(is_text);
        let is_simple = |samples: &Samples| {
            samples.syncs().runs().iter().all(|r| r.1) && samples.shifts().runs().iter().all(|r| r.1 == 0)
        };
        stands_alone && is_simple(&self.samples)
    }

    /// The number of samples in front of a sample that a decoder needs to be
    /// in the right state for it. For video, that follows from the sync
    /// samples alone.
    pub fn preroll(&self, moov: &[u8]) -> Preroll {
        if self.kind != "audio" {
            return Preroll::Samples(0);
        }
        // The descriptions of the groups `roll` and `prol` are a signed
        // number of samples, negative for samples in front.
        let distance = |b: &BoxFull| {
            let d = body(moov, b);
            if !matches!(d.get(4..8), Some(b"roll" | b"prol")) {
                return None;
            }
            let (count, at) = match d[0] {
                0 => (u32_at(d, 8)?, 12),
                1 if u32_at(d, 8)? == 2 => (u32_at(d, 12)?, 16),
                _ => return None,
            };
            let rows = d.get(at..at + 2 * count as usize)?;
            rows.chunks_exact(2).map(|r| -(i16::from_be_bytes([r[0], r[1]]) as i32)).max()
        };
        let stated = self.stbl.iter().filter(|b| &b.typ == b"sgpd").filter_map(distance).max();
        if let Some(distance) = stated.filter(|&d| d > 0) {
            return Preroll::Samples(distance as usize);
        }
        match self.codec.as_str() {
            "mp3" => {
                let (_, place) = &self.entries[0];
                let stated = sample_entry::describe(&moov[place.clone()], self.stsd_version, self.kind);
                let (bytes, others) = mp3::reach(stated.sample_rate.unwrap_or(0), stated.channels.unwrap_or(0));
                Preroll::Bytes { bytes, others, more: mp3::RUN_UP }
            }
            // Each frame of uncompressed sound stands for itself.
            "sowt" | "twos" | "raw" | "none" | "in24" | "in32" | "fl32" | "fl64" | "lpcm" | "ipcm" | "fpcm"
            | "ulaw" | "alaw" => Preroll::Samples(0),
            _ => Preroll::Samples(1),
        }
    }
}

/// What a decoder needs in front of the first sample whose output counts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Preroll {
    Samples(usize),
    /// As many samples as hold this number of `bytes`, if `others` of each don't count, and
    /// some `more`.
    Bytes { bytes: u32, others: u32, more: usize },
}

// ===================== The timeline =====================

/// a / b, rounded to the nearest integer, halves upwards.
fn divide_rounded(a: i128, b: i128) -> i128 {
    (2 * a + b).div_euclid(2 * b)
}

/// A time that is counted `from` times a second, counted `to` times a second
/// and rounded like a quotient. Nothing overflows for times up to 2⁶⁰ seconds
/// and for up to 2⁶² counts a second.
fn rescale(time: i128, from: i128, to: i128) -> i128 {
    // Whole seconds are converted on their own to keep the products small.
    let (seconds, rest) = (time.div_euclid(from), time.rem_euclid(from));
    seconds * to + divide_rounded(rest * to, from)
}

fn lcm(a: u128, b: u128) -> u128 {
    let (mut x, mut y) = (a, b);
    while y != 0 {
        (x, y) = (y, x % y);
    }
    a / x * b
}

/// Counts time in units that all timescales of an operation divide, so that
/// times of different tracks and files can be compared exactly.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Clock {
    /// Ticks per second.
    pub rate: i128,
}

/// The clock for timescales whose least common multiple is too large. It
/// rounds each time to a tick, which is far shorter than any unit.
const PICOSECONDS: i128 = 1_000_000_000_000;

impl Clock {
    pub fn new(timescales: impl IntoIterator<Item = u32>) -> Clock {
        let mut rate = 1;
        for timescale in timescales {
            rate = lcm(rate, timescale as u128);
            if rate > 1 << 62 {
                return Clock { rate: PICOSECONDS };
            }
        }
        Clock { rate: rate as i128 }
    }

    /// How many ticks the results of two calculations of the same time can be
    /// apart. Each of them converts less than ten times.
    pub fn error(&self) -> i128 {
        match self.rate {
            PICOSECONDS => 10,
            _ => 0,
        }
    }

    /// The time `value`, stated in units of `timescale`, in ticks.
    pub fn ticks(&self, value: i64, timescale: u32) -> i128 {
        rescale(value as i128, timescale as i128, self.rate)
    }

    /// The time `time` in units of `timescale`, rounded to the nearest one.
    pub fn units(&self, time: i128, timescale: u32) -> i128 {
        rescale(time, self.rate, timescale as i128)
    }

    /// The time `time` in units of `timescale`, rounded up.
    pub fn units_up(&self, time: i128, timescale: u32) -> i128 {
        let (seconds, rest) = (time.div_euclid(self.rate), time.rem_euclid(self.rate));
        let timescale = timescale as i128;
        seconds * timescale - (-rest * timescale).div_euclid(self.rate)
    }

    /// Whether `time` is a whole number of units of `timescale`.
    pub fn is_whole(&self, time: i128, timescale: u32) -> bool {
        let units = self.units(time, timescale);
        i64::try_from(units).map_or(false, |units| self.ticks(units, timescale) == time)
    }

    /// The time `ticks` of the clock `from` in ticks of this one.
    pub fn convert(&self, ticks: i128, from: Clock) -> i128 {
        rescale(ticks, from.rate, self.rate)
    }

    pub fn seconds(&self, ticks: i128) -> f64 {
        ticks as f64 / self.rate as f64
    }

    /// The decimal number `seconds`, which is not negative, in ticks.
    pub fn from_seconds(&self, seconds: f64) -> i128 {
        if seconds >= LONGEST as f64 {
            return LONGEST * self.rate;
        }
        // The shortest decimal number that stands for the value is the one
        // that was given.
        let number = format!("{seconds}");
        let (whole, fraction) = number.split_once('.').unwrap_or((&number, ""));
        let digits = &fraction[..fraction.len().min(18)];
        let parse = |s: &str| s.parse::<i128>().unwrap_or(0);
        let scale = 10i128.pow(digits.len() as u32);
        parse(whole) * self.rate + rescale(parse(digits), scale, self.rate)
    }
}

/// A part of the media that the movie plays without interruption. All times
/// are in ticks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Piece {
    /// When the movie plays it.
    pub start: i128,
    pub end: i128,
    /// The time within the media at the start.
    pub media: i128,
}

/// How many samples more than the track has a movie can show, if a component
/// has to go through all of them (§4.4).
const REPEATED: usize = 1 << 24;

/// When the movie shows a sample, in ticks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shown {
    /// The number of the sample in decoding order, from 0.
    pub sample: usize,
    pub start: i128,
    pub end: i128,
}

/// Samples that are shown one after another, each for the same time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Run {
    pub first: Shown,
    /// How many there are. Their numbers follow each other.
    pub count: usize,
}

impl Run {
    fn single(first: Shown) -> Run {
        Run { first, count: 1 }
    }

    /// The sample `index` of the run, from 0.
    fn sample(&self, index: usize) -> Shown {
        let Shown { sample, start, end } = self.first;
        let later = (end - start) * index as i128;
        Shown { sample: sample + index, start: start + later, end: end + later }
    }

    fn samples(self) -> impl Iterator<Item = Shown> {
        (0..self.count).map(move |index| self.sample(index))
    }

    /// What follows the first `count` samples.
    pub fn behind(&self, count: usize) -> Option<Run> {
        (count < self.count).then(|| Run { first: self.sample(count), count: self.count - count })
    }

    /// What is shown of the run from `from` to `to`. The first and the last
    /// sample become runs of their own, since they can be cut.
    fn within(self, from: i128, to: i128) -> impl Iterator<Item = Run> {
        let Shown { start, end, .. } = self.first;
        // The samples that end behind `from` and begin in front of `to`.
        let shown = match self.count {
            1 => 0..1,
            count => {
                let whole = |time: i128| time.div_euclid(end - start).clamp(0, count as i128) as usize;
                whole(from - start)..whole(to - start + (end - start - 1))
            }
        };
        let cut = move |index| {
            let shown = self.sample(index);
            Run::single(Shown { start: shown.start.max(from), end: shown.end.min(to), ..shown })
        };
        let inner = (shown.len() > 2).then(|| Run { first: self.sample(shown.start + 1), count: shown.len() - 2 });
        let runs = [
            (!shown.is_empty()).then(|| cut(shown.start)),
            inner,
            (shown.len() > 1).then(|| cut(shown.end - 1)),
        ];
        runs.into_iter().flatten().filter(|run| run.first.start < run.first.end)
    }
}

/// Consecutive samples with the same duration, which is not 0.
struct Stretch {
    /// The number of the first sample, and its decode time.
    first: usize,
    time: i64,
    count: u32,
    duration: u32,
}

/// The samples that the media shows for some time, in presentation order.
enum Order {
    /// The samples are presented in decoding order, all with this offset.
    Decoding(i64, Vec<Stretch>),
    /// The composition times and numbers of the samples, sorted.
    Sorted(Vec<(i64, u32)>),
}

/// What a movie plays of a track, and when.
pub struct Timeline<'a> {
    pub pieces: Vec<Piece>,
    samples: &'a Samples,
    order: Order,
    /// The last picture, if it has no duration: it appears when the media ends.
    momentary: Option<usize>,
    /// It is not shown at this time or later.
    limit: i128,
    /// The end of the media, in units of the timescale.
    end: i64,
    timescale: u32,
    clock: Clock,
    /// The ticks per unit of the timescale, if that is a whole number.
    unit: Option<i128>,
}

impl<'a> Timeline<'a> {
    fn new(track: &'a Track, movie_timescale: u32, origin: i128, clock: Clock) -> Timeline<'a> {
        let Track { samples, timescale, .. } = track;
        let timescale = *timescale;
        let order = match samples.shift.runs() {
            [] => Order::Decoding(0, samples.stretches()),
            [(_, shift)] => Order::Decoding(*shift as i64, samples.stretches()),
            _ => {
                let mut times: Vec<(i64, u32)> =
                    samples.iter().enumerate().map(|(i, s)| (s.composition(), i as u32)).collect();
                times.sort_unstable();
                // Of samples with the same time, the last one replaces the
                // others at once.
                times.dedup_by(|next, kept| next.0 == kept.0 && {
                    kept.1 = next.1;
                    true
                });
                Order::Sorted(times)
            }
        };
        let extent = samples.extent(0..samples.count).unwrap_or(Extent { first: 0, last: 0, end: 0 });
        let media = clock.ticks(extent.first, timescale)..clock.ticks(extent.end, timescale);
        let last = match &order {
            Order::Decoding(..) => samples.count.checked_sub(1),
            Order::Sorted(times) => times.last().map(|time| time.1 as usize),
        };
        let momentary = last.filter(|_| track.ends_with_moment(0..samples.count));

        let mut pieces = Vec::new();
        let mut add = |start: i128, length: Option<i128>, from: i128, normal: bool| {
            // What lies in front of the first sample or behind the last one
            // plays nothing.
            let begin = from.max(media.start);
            let stop = match length {
                Some(length) if normal => (from + length).min(media.end),
                Some(length) => begin + length,
                None => media.end,
            };
            if samples.count > 0 && stop >= begin && length != Some(0) {
                pieces.push(Piece { start: start + begin - from, end: start + stop - from, media: begin });
            }
        };
        match track.edits.as_deref().filter(|e| !e.is_empty()) {
            None => add(-origin, None, 0, true),
            Some(edits) => {
                let mut at = -origin;
                for (number, edit) in edits.iter().enumerate() {
                    let length = clock.ticks(edit.segment_duration as i64, movie_timescale);
                    if edit.media_time >= 0 {
                        let normal = edit.media_rate == NORMAL_RATE;
                        // The last edit can state that everything follows.
                        let is_open = edit.segment_duration == 0 && normal && number + 1 == edits.len();
                        let length = Some(length).filter(|_| !is_open);
                        add(at, length, clock.ticks(edit.media_time, timescale), normal);
                    }
                    at += length;
                }
            }
        }
        let unit = Some(clock.rate / timescale as i128).filter(|unit| unit * timescale as i128 == clock.rate);
        let (limit, end) = (i128::MAX, extent.end);
        let mut line = Timeline { pieces, samples, order, momentary, limit, end, timescale, clock, unit };
        line.drop_empty_pieces();
        line
    }

    /// Drop the pieces that play nothing. The last one can consist of nothing
    /// but the time at which the last picture appears.
    fn drop_empty_pieces(&mut self) {
        let end = self.momentary.map(|_| self.clock.ticks(self.end, self.timescale));
        let is_moment = |p: &Piece| p.start == p.end && Some(p.media) == end && p.start < self.limit;
        self.pieces.retain(|p| p.start < p.end || is_moment(p));
        let last = self.pieces.pop();
        self.pieces.retain(|p| p.start < p.end);
        self.pieces.extend(last);
    }

    /// The clock whose ticks the times of the timeline are.
    pub fn clock(&self) -> Clock {
        self.clock
    }

    /// The latest time at which the track plays something.
    pub fn end(&self) -> i128 {
        self.pieces.iter().map(|p| p.end).max().unwrap_or(0)
    }

    /// For how long the track plays something.
    pub fn played(&self) -> i128 {
        self.pieces.iter().map(|p| p.end - p.start).sum()
    }

    /// Restrict the timeline to the time from `from` to `to`. A last picture
    /// without a duration that appears at `to` belongs to it if it is `closed`.
    pub fn clip(&mut self, from: i128, to: i128, closed: bool) {
        for piece in &mut self.pieces {
            let start = piece.start.max(from);
            *piece = Piece { start, end: piece.end.min(to), media: piece.media + start - piece.start };
        }
        if !closed {
            self.limit = self.limit.min(to);
        }
        self.drop_empty_pieces();
    }

    /// From the first to the last sample that the movie shows, in decoding
    /// order. `None` if it shows none.
    pub fn span(&self) -> Option<Range<usize>> {
        let samples = self.runs().map(|run| run.first.sample..run.first.sample + run.count);
        samples.reduce(|all, these| all.start.min(these.start)..all.end.max(these.end))
    }

    /// The piece that shows something at `time`.
    pub fn piece_at(&self, time: i128) -> Option<&Piece> {
        let piece = self.pieces[..self.pieces.partition_point(|p| p.start <= time)].last()?;
        let is_moment = || self.moment().is_some_and(|shown| shown.start == time);
        Some(piece).filter(|piece| time < piece.end || is_moment())
    }

    /// The sample that is shown last.
    pub fn last(&self) -> Option<Shown> {
        self.shown_by(i128::MAX)
    }

    /// The last sample that appears at `time` or earlier: the one that is shown
    /// at `time`, or if the movie shows none then, the one that was shown last.
    pub fn shown_by(&self, time: i128) -> Option<Shown> {
        let piece = &self.pieces[..self.pieces.partition_point(|p| p.start <= time)].last()?;
        let within = time.min(piece.end - 1) - piece.start;
        self.moment().filter(|s| s.start <= time).or_else(|| {
            let shown = self.runs_in(piece, piece.media + within).flat_map(Run::samples);
            shown.take_while(|s| s.start <= piece.start + within).last()
        })
    }

    /// The sample that is shown when a user asks for the picture at `time`
    /// seconds (frame specification, §4.3).
    pub fn picture_at(&self, time: &Dec) -> Option<Shown> {
        self.shown_by(time.last_tick(self.clock.rate)).or_else(|| self.shown().next())
    }

    /// The samples that the movie shows, in the order of the pieces. A sample
    /// is shown until the next one in presentation order appears. A last picture
    /// without a duration begins and ends at the same time.
    pub fn shown(&self) -> impl Iterator<Item = Shown> + '_ {
        self.runs().flat_map(Run::samples)
    }

    /// The same samples in runs. Few runs are enough for a long recording of
    /// sound.
    pub fn runs(&self) -> impl Iterator<Item = Run> + '_ {
        let shown = self.pieces.iter().flat_map(|piece| self.runs_in(piece, piece.media));
        shown.chain(self.moment().map(Run::single))
    }

    /// The samples that the movie shows for some time in `piece`, from the
    /// media time `time` on.
    fn runs_in<'b>(&'b self, piece: &'b Piece, time: i128) -> impl Iterator<Item = Run> + 'b {
        let time_of = |media: i128| piece.start + media - piece.media;
        self.from(time)
            .map(move |Run { first, count }| {
                Run { first: Shown { start: time_of(first.start), end: time_of(first.end), ..first }, count }
            })
            .take_while(|run| run.first.start < piece.end)
            .flat_map(|run| run.within(piece.start, piece.end))
    }

    /// The last picture, if it has no duration and the movie shows it at the
    /// very end. Nothing follows there, so it stays on the screen. At the end
    /// of another piece, the next one or a pause replaces it at once.
    pub fn moment(&self) -> Option<Shown> {
        let (sample, &Piece { start, end, media }) = (self.momentary?, self.pieces.last()?);
        let is_whole = media + end - start == self.clock.ticks(self.end, self.timescale);
        (is_whole && end < self.limit).then_some(Shown { sample, start: end, end })
    }

    /// Refuse an edit list that repeats the media so often that nothing can go
    /// through all samples that it shows (§4.4).
    pub fn check_repeats(&self) -> R<()> {
        self.repeats_at_most(REPEATED, |run| run.count)
    }

    /// The same for what goes through the runs of these samples.
    pub fn check_repeated_runs(&self) -> R<()> {
        self.repeats_at_most(REPEATED, |_| 1)
    }

    /// Check that the movie shows at most `most` samples more than there are,
    /// if a run counts as many as `size` states.
    fn repeats_at_most(&self, most: usize, size: impl Fn(&Run) -> usize) -> R<()> {
        let (limit, mut shown) = (self.samples.count + most, 0);
        let mut goes_beyond = |run: Run| {
            shown += size(&run);
            shown > limit
        };
        // A piece shows no sample twice.
        match self.pieces.len().saturating_mul(self.samples.count) > limit && self.runs().any(&mut goes_beyond) {
            false => Ok(()),
            true => Err(unsupported("unsupported_edit_list", "the edit list repeats the media too often")),
        }
    }

    /// The samples from the one that is presented at the media time `time` on,
    /// in presentation order, with the media times at which they appear and
    /// disappear.
    fn from(&self, time: i128) -> Box<dyn Iterator<Item = Run> + '_> {
        let ticks = move |units: i64| match self.unit {
            Some(unit) => units as i128 * unit,
            None => self.clock.ticks(units, self.timescale),
        };
        let run = move |sample: usize, from: i64, to: i64, count: usize| {
            Run { first: Shown { sample, start: ticks(from), end: ticks(to) }, count }
        };
        // A unit earlier, since the time can be rounded.
        let units = (self.clock.units(time, self.timescale) - 1).clamp(i64::MIN as i128, i64::MAX as i128) as i64;
        match &self.order {
            Order::Decoding(shift, stretches) => {
                let time = units.saturating_sub(*shift);
                let rest = &stretches[stretches.partition_point(|s| s.time <= time).saturating_sub(1)..];
                let skip = |s: &Stretch| (time.saturating_sub(s.time) / s.duration as i64).clamp(0, s.count as i64 - 1);
                let first = rest.first().map_or(0, skip) as usize;
                Box::new(rest.iter().enumerate().flat_map(move |(n, s)| {
                    let (first, duration) = (if n == 0 { first } else { 0 }, s.duration as i64);
                    let count = s.count as usize;
                    // If times are rounded, each sample has its own length.
                    let alike = if self.unit.is_some() { count - first } else { 1 };
                    (first..count).step_by(alike).map(move |i| {
                        let from = s.time + i as i64 * duration + shift;
                        run(s.first + i, from, from + duration, alike)
                    })
                }))
            }
            Order::Sorted(times) => {
                let first = times.partition_point(|t| t.0 <= units).saturating_sub(1);
                Box::new((first..times.len()).map(move |i| {
                    let next = times.get(i + 1).map_or(self.end, |t| t.0);
                    run(times[i].1 as usize, times[i].0, next, 1)
                }))
            }
        }
    }
}

#[cfg(test)]
#[path = "movie_tests.rs"]
mod tests;
