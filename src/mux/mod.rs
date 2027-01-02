//! Writing samples into a new MP4, MOV, Matroska or WebM file without re-encoding
//! them, and checking that file against its inputs. Used by remux, cut,
//! extract and join. The rules are those of the movie model specification, §5
//! to §7.

pub(crate) mod boxes;
mod command;
pub mod compose;
pub mod container;
mod entries;
pub mod foreign;
pub mod matroska;
pub mod new_entries;
mod parameters;
pub mod report;
mod text;
mod verify;

use crate::digest::Digest;
use crate::input::Input;
use crate::movie::{Chunk, Clock, Movie, Piece, Places, Samples, Shown, Timeline};
use crate::output::{write_failed, Temporary};
use crate::sample_entry::{foreign_codec, foreign_private};
use crate::{unsupported, PErr, R};
use matroska::Format;
use parameters::ParameterSets;
use std::io::{BufWriter, Write};
use std::ops::Range;

pub use command::{describe_tracks, rate, Options};
pub use entries::differences;
pub use matroska::other_boxes;
pub use report::{Report, Section, Value};
pub use verify::{passed, Check};

/// The media is copied in blocks of at most this many bytes.
const BLOCK: u64 = 1 << 20;

/// Samples of one track of an input that follow each other in the output, and
/// what the output plays of them. Times are in ticks of the plan's clock.
pub struct Part {
    /// The number of the input, from 0.
    pub input: usize,
    /// The number of the track in the input, from 0.
    pub track: usize,
    /// The samples to copy, in decoding order.
    pub samples: Range<usize>,
    /// The time of the input that the output plays.
    pub from: i128,
    pub to: i128,
    /// When the output plays the time `from`.
    pub at: i128,
    /// Whether the last picture stays until the end of the part.
    pub hold: bool,
    /// Whether a last picture that appears at the time `to`, and states no
    /// duration, belongs to the part.
    pub closed: bool,
}

/// How the names of the checks refer to a track.
#[derive(Clone, Copy, PartialEq)]
pub enum Names {
    /// `stream0.codec_type`, `track0.sample_count`
    Numbered,
    /// `stream[0].codec_type`, `stream[0].samples`
    Indexed,
}

/// What to write.
pub struct Plan<'a> {
    pub inputs: &'a [Movie],
    pub clock: Clock,
    /// The parts of each track of the output, at least one per track. The
    /// first one belongs to the first input.
    pub tracks: Vec<Vec<Part>>,
    /// Whether the output plays the only input from its start to its end, so
    /// that everything that refers to samples or times stays valid.
    pub whole: bool,
    /// Whether the output is a file for a single sound track.
    pub sound: bool,
    pub faststart: bool,
    pub names: Names,
}

/// A track of the written file.
pub struct Stream {
    pub codec: String,
    pub kind: &'static str,
    pub samples: usize,
    /// For how long it plays something, in seconds.
    pub duration: f64,
}

/// What is known about the file after it was written and checked.
pub struct Written {
    pub size: u64,
    pub streams: Vec<Stream>,
    pub checks: Vec<Check>,
    /// Paths of the boxes of the inputs that are not in the output.
    pub not_carried_over: Vec<String>,
}

impl<'a> Plan<'a> {
    /// What copies all tracks of the only input as they are.
    pub fn copy(inputs: &'a [Movie], faststart: bool) -> Plan<'a> {
        let clock = Clock::new(inputs[0].timescales());
        let to = length(&inputs[0], clock);
        let part = |(track, source): (usize, &crate::movie::Track)| {
            vec![Part { input: 0, track, samples: 0..source.samples.count(), from: 0, to, at: 0, hold: false, closed: true }]
        };
        let tracks = inputs[0].tracks.iter().enumerate().map(part).collect();
        Plan { inputs, clock, tracks, whole: true, sound: false, faststart, names: Names::Numbered }
    }

    fn source(&self, part: &Part) -> &crate::movie::Track {
        &self.inputs[part.input].tracks[part.track]
    }

    /// What a part plays, in ticks of `clock`.
    fn line(&self, part: &Part, clock: Clock) -> Timeline<'_> {
        let mut line = self.inputs[part.input].timeline(part.track, clock);
        let [from, to] = [part.from, part.to].map(|time| clock.convert(time, self.clock));
        line.clip(from, to, part.closed);
        line
    }

    /// Whether tables and edit lists of the input can be used as they are.
    fn is_verbatim(&self) -> bool {
        self.whole && !self.inputs[0].fragmented
    }
}

/// Refuse a movie whose samples cannot be copied into another file. Some reasons
/// only count in the tracks for which `is_copied` holds, and some depend on the format
/// of the other file, which is `None` for MP4 and MOV.
pub fn check_input(movie: &Movie, format: Option<Format>, is_copied: impl Fn(&Movie, usize) -> bool) -> R<()> {
    for (index, track) in movie.tracks.iter().enumerate() {
        // `encv`, `enca`, `enct` and so on.
        if track.entries.iter().any(|(typ, _)| typ.starts_with(b"enc")) {
            return Err(unsupported("unsupported_combination", "the file is encrypted"));
        }
        if let Some((_, place)) = track.entries.iter().find(|(typ, _)| format.is_none() && typ == b"mkv " && is_copied(movie, index)) {
            let entry = &movie.moov[place.clone()];
            let codec = String::from_utf8_lossy(foreign_codec(entry, track.stsd_version, track.kind));
            let message = match foreign_private(entry, track.stsd_version, track.kind) {
                Some(_) => format!("track {index} has the codec {codec}, which cannot be written to an MP4 or MOV file yet; an output whose name ends with .mkv can contain it, and `remux --without {index}` leaves the track out"),
                None => format!("track {index} has the codec {codec}, which cannot be written to an MP4 or MOV file; `convert --qp 20` makes H.264 of pictures that are not transparent"),
            };
            return Err(PErr { details: Some(describe_tracks(movie)), ..unsupported("unsupported_codec", &message) });
        }
        if track.entries.iter().any(|(typ, _)| typ == b"VVC ") && is_copied(movie, index) {
            // Its entry is known to nobody else: the reader does not form the record `vvcC`.
            let message = format!("track {index} is H.266 without a container, which can be read, but not written to other files yet");
            return Err(PErr { details: Some(describe_tracks(movie)), ..unsupported("unsupported_codec", &message) });
        }
        if track.counts_frames {
            let message = "the file counts the frames of sound and not the packets that contain them";
            return Err(unsupported("unsupported_combination", message));
        }
    }
    if movie.tracks.iter().all(|t| t.samples.count() == 0) {
        return Err(unsupported("no_samples", "the file describes tracks, but contains no samples"));
    }
    Ok(())
}

/// The latest time at which a track of the movie plays something.
pub fn length(movie: &Movie, clock: Clock) -> i128 {
    (0..movie.tracks.len()).map(|i| movie.timeline(i, clock).end()).max().unwrap_or(0)
}

// ===================== The tracks of the output =====================

/// A part of the media that the movie plays without interruption: from `start`
/// to `end` in ticks, from `media` on in units of the media timescale.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Played {
    start: i128,
    end: i128,
    media: i64,
}

/// A track of the output.
struct Track {
    samples: Samples,
    timescale: u32,
    played: Vec<Played>,
    /// Whether the movie shows a last picture without a duration at its end.
    moment: bool,
    /// The sum of a decode time of the input, in ticks, and this is about the
    /// time at which the output plays the sample. One value per part.
    shifts: Vec<i128>,
}

fn too_long() -> PErr {
    unsupported("unsupported_format", "a time of the output does not fit into its field")
}

/// A time that is rounded to a unit of this timescale is off by at most a
/// millisecond.
const FINE: u32 = 500;

fn is_fine(timescale: u32) -> bool {
    timescale >= FINE
}

impl Track {
    /// Add what the movie plays next. If it goes on with the media that
    /// follows, it becomes one piece with what is played before.
    fn play(&mut self, next: Played, clock: Clock) {
        if let Some(last) = self.played.last_mut() {
            let (time, media) = (next.start - last.start, (next.media - last.media) as i128);
            let follows = clock.is_whole(time, self.timescale) || is_fine(self.timescale);
            if next.start == last.end && follows && clock.units(time, self.timescale) == media {
                last.end = next.end;
                return;
            }
        }
        self.played.push(next);
    }

    /// Where the media of all pieces has to end. `next` is the time at which
    /// the movie plays the next one.
    fn stop(&self, clock: Clock, next: Option<i128>) -> R<i64> {
        let last = self.played.len().saturating_sub(1);
        let stops = self.played.iter().enumerate().map(|(number, piece)| {
            let length = piece.end - piece.start;
            let goes_on = number == last && next == Some(piece.end) && is_fine(self.timescale);
            let units = match goes_on {
                true => clock.units(length, self.timescale),
                false => clock.units_up(length, self.timescale),
            };
            piece.media as i128 + units
        });
        i64::try_from(stops.max().unwrap_or(0)).map_err(|_| too_long())
    }
}

/// How much shorter than in the input the first and the last sample of a part
/// are, because the output shows only a part of their time. An edit list could
/// state the same, but not all readers follow it within a subtitle. It has to
/// if the text states times of its own, which count from its start.
fn trimmed(plan: &Plan, part: &Part, line: &Timeline) -> R<[u32; 2]> {
    let track = plan.source(part);
    let samples = &track.samples;
    let ends = |p: &Piece| (p.media, p.media + p.end - p.start);
    let first = line.pieces.iter().map(|p| ends(p).0).min();
    let last = line.pieces.iter().map(|p| ends(p).1).max();
    let (Some(first), Some(last), Some(extent)) = (first, last, samples.extent(part.samples.clone())) else {
        return Ok([0, 0]);
    };
    if plan.whole || !track.is_divisible() {
        return Ok([0, 0]);
    }
    let duration = |sample: usize| samples.durations().from(sample).next().unwrap_or(0) as i128;
    // A sample from which more would have to be taken is not shown at all.
    let within = |units: i128, limit: i128| if (0..limit).contains(&units) { units } else { 0 };
    let front = plan.clock.units(first, track.timescale) - extent.first as i128;
    let mut front = within(front, duration(part.samples.start));
    if front > 0 && text::has_inner_times(&plan.inputs[part.input], part.track, part.samples.start)? {
        front = 0;
    }
    let taken = if part.samples.len() == 1 { front } else { 0 };
    let back = extent.end as i128 - plan.clock.units_up(last, track.timescale);
    Ok([front as u32, within(back, duration(part.samples.end - 1) - taken) as u32])
}

fn assemble(plan: &Plan, parts: &[Part]) -> R<Track> {
    let clock = plan.clock;
    let timescale = plan.source(&parts[0]).timescale;
    let ticks = |units: i64| clock.ticks(units, timescale);
    let (played, shifts) = (Vec::new(), Vec::new());
    let mut track = Track { samples: Samples::default(), timescale, played, moment: false, shifts };
    // Where the media of the parts so far ends, and the last sample of them.
    // And whether the last picture has no duration.
    let (mut end, mut tail, mut is_open) = (0, 0, false);
    for part in parts {
        if plan.source(part).changes_speed() && !plan.is_verbatim() {
            let (input, track) = (part.input, part.track);
            let message = format!("input {input} track {track}: the edit list plays a part at another speed");
            return Err(unsupported("unsupported_edit_list", &message));
        }
        let source = &plan.source(part).samples;
        let origin = source.time(part.samples.start);
        let Some(extent) = source.extent(part.samples.clone()) else {
            track.shifts.push(part.at - ticks(origin));
            continue;
        };
        let mut line = plan.line(part, clock);
        // The verification compares everything that is shown.
        line.check_repeated_runs()?;
        let shift = part.at - part.from;

        // The media of a part begins where that of the preceding part ends.
        let stop = track.stop(clock, line.pieces.first().map(|p| p.start + shift))?;
        let gap = end.max(stop) - (track.samples.length() + extent.first - origin);
        if track.samples.count() > 0 && gap > 0 {
            track.samples.lengthen(gap).ok_or_else(too_long)?;
        }
        let trimmed = trimmed(plan, part, &line)?;
        let base = track.samples.length() - origin - trimmed[0] as i64;
        track.samples.append(source, part.samples.clone(), trimmed);
        end = base + extent.end - trimmed[1] as i64;
        tail = base + source.extent(part.samples.end - 1..part.samples.end).map_or(0, |e| e.end) - trimmed[1] as i64;
        is_open = plan.source(part).ends_with_moment(part.samples.clone());

        let first = line.pieces.first().map_or(part.from - ticks(origin), |p| p.start - p.media);
        track.shifts.push(first + shift);
        // Only the last picture can stay, not one that hidden pictures follow.
        let time = |s: Shown| source.extent(s.sample..s.sample + 1).map(|e| e.first);
        if part.hold && line.last().and_then(time) == Some(extent.last) {
            line.pieces.last_mut().into_iter().for_each(|piece| piece.end = part.to);
        }
        for piece in &line.pieces {
            let media = clock.units(piece.media, timescale) as i64 + base;
            track.play(Played { start: piece.start + shift, end: piece.end + shift, media }, clock);
        }
        track.moment = line.moment().is_some();
    }
    if plan.is_verbatim() {
        // The edit list stays as it is, even where it refers to times without
        // samples.
        return Ok(track);
    }
    // A picture can stay longer than the samples state, because the one that
    // follows is not part of the output. And if a last picture without a
    // duration is not shown, it gets one: then it appears in front of the end
    // of the media, and all players leave it out alike.
    let stop = track.stop(clock, None)?.max(end + (is_open && !track.moment) as i64);
    if stop > end {
        track.samples.lengthen(stop - tail).ok_or_else(too_long)?;
    }

    let earliest = track.played.iter().map(|p| p.media).min().unwrap_or(0);
    if earliest < 0 {
        // An edit list cannot refer to a time in front of the first sample.
        let by = i32::try_from(-earliest).map_err(|_| too_long())?;
        track.samples.delay(by).ok_or_else(too_long)?;
        track.played.iter_mut().for_each(|p| p.media += by as i64);
    }
    Ok(track)
}

// ===================== The media data =====================

/// Samples of a track that lie next to each other in the output.
struct Block {
    track: usize,
    part: usize,
    /// The numbers of the samples in the input.
    samples: Range<usize>,
    entry: u32,
    bytes: u64,
    /// About when the output plays the first one, in ticks.
    time: i128,
}

/// The samples of all tracks, in blocks of at most half a second, in the order
/// of time.
fn interleave(plan: &Plan, tracks: &[Track]) -> Vec<Block> {
    let mut blocks = Vec::new();
    for (index, (parts, track)) in plan.tracks.iter().zip(tracks).enumerate() {
        let mut time = i128::MIN;
        for (number, (part, shift)) in parts.iter().zip(&track.shifts).enumerate() {
            let limit = (track.timescale / 2).max(1) as u64;
            for batch in plan.source(part).samples.split(part.samples.clone(), limit) {
                // Never earlier than the preceding block of the same track.
                time = time.max(plan.clock.ticks(batch.time, track.timescale) + shift);
                blocks.push(Block {
                    track: index,
                    part: number,
                    samples: batch.samples,
                    entry: batch.entry,
                    bytes: batch.bytes,
                    time,
                });
            }
        }
    }
    blocks.sort_by_key(|b| (b.time, b.track));
    blocks
}

/// State in `tracks` that the blocks lie one after another from `at` on.
fn place(blocks: &[Block], tracks: &mut [Track], mut at: u64) {
    let mut chunks = vec![(0, Vec::new()); tracks.len()];
    for block in blocks {
        let (first, chunks) = &mut chunks[block.track];
        chunks.push(Chunk { offset: at, first: *first, entry: block.entry });
        *first += block.samples.len();
        at += block.bytes;
    }
    for (track, (_, chunks)) in tracks.iter_mut().zip(chunks) {
        track.samples.place(chunks);
    }
}

/// Read the next `count` samples of `places` from the file of `movie`, as many
/// at once as lie next to each other. Add their bytes to the digest, show each
/// sample to `sets`, and hand the bytes to `then`.
fn read_samples(
    movie: &Movie,
    places: &mut Places,
    mut count: usize,
    digest: &mut Digest,
    mut sets: Option<&mut ParameterSets>,
    mut then: impl FnMut(&[u8]) -> R<()>,
) -> R<()> {
    let mut buffer = Vec::new();
    loop {
        let sizes = places.sizes();
        let Some(row) = places.next_row(BLOCK, count) else { return Ok(()) };
        count -= row.count;
        // A single sample can be larger than a block.
        let mut at = 0;
        loop {
            buffer.resize((row.bytes - at).min(BLOCK) as usize, 0);
            movie.read(row.offset + at, &mut buffer)?;
            digest.update(&buffer);
            then(&buffer)?;
            if let Some(sets) = sets.as_deref_mut().filter(|_| at == 0) {
                let mut rest = &buffer[..];
                for size in sizes.clone().take(row.count) {
                    let (sample, behind) = rest.split_at(rest.len().min(size as usize));
                    sets.read(sample);
                    rest = behind;
                }
            }
            at += buffer.len() as u64;
            if at == row.bytes {
                break;
            }
        }
    }
}

/// Copy the samples of all blocks to `out`. Returns the digest of each track.
fn copy(plan: &Plan, blocks: &[Block], out: &mut impl Write) -> R<Vec<String>> {
    let mut digests: Vec<Digest> = plan.tracks.iter().map(|_| Digest::new()).collect();
    let sets = |parts: &Vec<Part>| parts.get(1).and_then(|p| ParameterSets::of(&plan.inputs[p.input], p.track));
    let mut sets: Vec<Option<ParameterSets>> = plan.tracks.iter().map(sets).collect();
    // For each track, the samples of the part that is being copied.
    let mut sources = vec![None; plan.tracks.len()];
    for block in blocks {
        let part = &plan.tracks[block.track][block.part];
        let sets = &mut sets[block.track];
        let source = sources[block.track].take().filter(|(number, _)| *number == block.part);
        let source = source.unwrap_or_else(|| {
            sets.iter_mut().for_each(ParameterSets::begin_input);
            (block.part, plan.source(part).samples.places(part.samples.clone()))
        });
        read_samples(
            &plan.inputs[part.input],
            &mut sources[block.track].insert(source).1,
            block.samples.len(),
            &mut digests[block.track],
            sets.as_mut(),
            |bytes| out.write_all(bytes).map_err(write_failed),
        )?;
        if sets.as_ref().is_some_and(ParameterSets::is_mixed) {
            let (input, track) = (part.input, part.track);
            return Err(PErr::with_details(
                "invalid_argument",
                "incompatible_streams",
                format!(
                    "input {input} track {track}: parameter_sets mismatch (an earlier input replaces those of the \
                     sample entry, and the first picture of this input does not bring them again)"
                ),
                format!("{{\"input_index\":{input},\"track\":{track},\"field\":\"parameter_sets\"}}"),
            ));
        }
    }
    Ok(digests.into_iter().map(Digest::finish).collect())
}

// ===================== The file =====================

/// Write the file that `plan` describes, check it, and only then give it the
/// name `output`. Its ending decides on the format.
pub fn write(plan: &Plan, output: &str, overwrite: bool) -> R<Written> {
    let temporary = Temporary::create(output)?;
    let written = match (Format::of(output), container::Format::of(output)) {
        (Some(format), _) => {
            let (movie, not_carried_over) = in_memory(plan)?;
            matroska::write(&movie, format, plan.faststart, &temporary, not_carried_over)?
        }
        (None, Some(format)) => {
            let (movie, not_carried_over) = in_memory(plan)?;
            container::write(movie, format, &temporary, not_carried_over)?
        }
        (None, None) => write_into(plan, &temporary)?,
    };
    temporary.put_in_place(output, overwrite)?;
    Ok(written)
}

/// The parts of a file. The boxes lie around the samples of all blocks.
struct Layout {
    front: Vec<u8>,
    moov: Vec<u8>,
    /// The header of the samples, and how many bytes these have.
    data: Vec<u8>,
    bytes: u64,
    blocks: Vec<Block>,
    /// Paths of the boxes of the inputs that are not in it.
    dropped: Vec<String>,
}

fn lay_out(plan: &Plan) -> R<Layout> {
    let mut tracks = plan.tracks.iter().map(|parts| assemble(plan, parts)).collect::<R<Vec<_>>>()?;
    let blocks = interleave(plan, &tracks);
    let bytes: u64 = blocks.iter().map(|b| b.bytes).sum();
    let front = boxes::front(plan, &tracks)?;

    // The size of `moov` depends on the width of the positions in it, but not
    // on the positions.
    let data = boxes::data_header(bytes);
    let behind = |moov: u64| front.bytes.len() as u64 + moov + data.len() as u64;
    let mut wide = behind(0) + bytes > u32::MAX as u64;
    let mut start = behind(0);
    if plan.faststart {
        place(&blocks, &mut tracks, 0);
        let mut size = boxes::moov(plan, &tracks, wide)?.bytes.len() as u64;
        if !wide && behind(size) + bytes > u32::MAX as u64 {
            wide = true;
            size = boxes::moov(plan, &tracks, wide)?.bytes.len() as u64;
        }
        start = behind(size);
    }
    place(&blocks, &mut tracks, start);
    let moov = boxes::moov(plan, &tracks, wide)?;
    let dropped = [front.dropped, moov.dropped].concat();
    Ok(Layout { front: front.bytes, moov: moov.bytes, data, bytes, blocks, dropped })
}

/// The movie that `plan` describes, without a file that contains it. It is checked like
/// a file. Its samples stay where they are.
fn in_memory(plan: &Plan) -> R<(Movie, Vec<String>)> {
    let layout = lay_out(plan)?;
    let size = (layout.front.len() + layout.moov.len() + layout.data.len()) as u64 + layout.bytes;
    let digests = copy(plan, &layout.blocks, &mut std::io::sink())?;
    let mut samples = Vec::new();
    for block in &layout.blocks {
        let part = &plan.tracks[block.track][block.part];
        let mut places = plan.source(part).samples.places(block.samples.clone());
        while let Some(row) = places.next_row(u64::MAX, usize::MAX) {
            samples.push(plan.inputs[part.input].input().part(row.offset..row.offset + row.bytes));
        }
    }
    let [front, moov, data] = [layout.front, layout.moov, layout.data].map(Input::from);
    let (moov_in_front, moov_behind) = if plan.faststart { (Some(moov), None) } else { (None, Some(moov)) };
    let parts = [front].into_iter().chain(moov_in_front).chain([data]).chain(samples).chain(moov_behind);
    let mut movie = verify::readable(Movie::read_input(Input::joined(parts)))?;
    let written = verify::verify(plan, &movie, size, &digests, &layout.dropped)?;
    for (track, parts) in movie.tracks.iter_mut().zip(&plan.tracks) {
        track.number = plan.inputs[parts[0].input].tracks[parts[0].track].number;
    }
    Ok((movie, written.not_carried_over))
}

/// Write the file that `plan` describes into a temporary file, and check it.
pub fn write_into(plan: &Plan, temporary: &Temporary) -> R<Written> {
    let Layout { front, moov, data, bytes, blocks, dropped } = lay_out(plan)?;
    let mut out = BufWriter::with_capacity(BLOCK as usize, &temporary.file);
    out.write_all(&front).map_err(write_failed)?;
    if plan.faststart {
        out.write_all(&moov).map_err(write_failed)?;
    }
    out.write_all(&data).map_err(write_failed)?;
    let digests = copy(plan, &blocks, &mut out)?;
    if !plan.faststart {
        out.write_all(&moov).map_err(write_failed)?;
    }
    out.flush().map_err(write_failed)?;
    drop(out);

    let size = front.len() + moov.len() + data.len();
    verify::verify(plan, &verify::readable(Movie::open(&temporary.path))?, size as u64 + bytes, &digests, &dropped)
}

#[cfg(test)]
mod tests;
