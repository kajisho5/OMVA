//! Writing samples of MP4 and MOV files into a new file without re-encoding
//! them, and checking that file against its inputs. Used by remux, cut,
//! extract and join. The rules are those of the movie model specification, §5
//! to §7.

mod boxes;
mod command;
mod digest;
mod entries;
mod parameters;
mod report;
mod verify;

use crate::movie::{Chunk, Clock, Movie, Sample, Samples};
use crate::{unsupported, PErr, R};
use digest::Digest;
use parameters::ParameterSets;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, ErrorKind, Write};
use std::ops::Range;
use std::path::Path;

pub use command::{describe_tracks, Options};
pub use entries::differences;
pub use report::{Report, Section, Value};
pub use verify::Check;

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

impl Plan<'_> {
    fn source(&self, part: &Part) -> &crate::movie::Track {
        &self.inputs[part.input].tracks[part.track]
    }

    /// Whether tables and edit lists of the input can be used as they are.
    fn is_verbatim(&self) -> bool {
        self.whole && !self.inputs[0].fragmented
    }
}

/// Refuse a movie whose samples cannot be copied into another file.
pub fn check_input(movie: &Movie) -> R<()> {
    for track in &movie.tracks {
        if track.entries.iter().any(|(typ, _)| matches!(typ, b"encv" | b"enca" | b"encs" | b"enct")) {
            return Err(unsupported("unsupported_combination", "the file is encrypted"));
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
    /// The sum of a decode time of the input, in ticks, and this is about the
    /// time at which the output plays the sample. One value per part.
    shifts: Vec<i128>,
}

fn too_long() -> PErr {
    unsupported("unsupported_format", "a time of the output does not fit into its field")
}

/// Whether a time that is rounded to a unit of the timescale is off by at most
/// a millisecond.
fn is_fine(timescale: u32) -> bool {
    timescale >= 500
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

    /// Where the media of the last piece has to end. `next` is the time at
    /// which the movie plays the next one.
    fn stop(&self, clock: Clock, next: Option<i128>) -> R<i64> {
        let Some(last) = self.played.last() else { return Ok(0) };
        let length = last.end - last.start;
        let units = match next == Some(last.end) && is_fine(self.timescale) {
            true => clock.units(length, self.timescale),
            false => clock.units_up(length, self.timescale),
        };
        i64::try_from(last.media as i128 + units).map_err(|_| too_long())
    }
}

fn assemble(plan: &Plan, parts: &[Part]) -> R<Track> {
    let clock = plan.clock;
    let timescale = plan.source(&parts[0]).timescale;
    let ticks = |units: i64| clock.ticks(units, timescale);
    let mut track = Track { samples: Samples::default(), timescale, played: Vec::new(), shifts: Vec::new() };
    // Where the media of the parts so far ends, and the last sample of them.
    let (mut end, mut tail) = (0, 0);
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
        let mut line = plan.inputs[part.input].timeline(part.track, clock);
        line.clip(part.from, part.to);
        let shift = part.at - part.from;

        // The media of a part begins where that of the preceding part ends.
        let stop = track.stop(clock, line.pieces.first().map(|p| p.start + shift))?;
        let gap = end.max(stop) - (track.samples.length() + extent.first - origin);
        if track.samples.count() > 0 && gap > 0 {
            track.samples.lengthen(gap).ok_or_else(too_long)?;
        }
        let base = track.samples.length() - origin;
        track.samples.append(source, part.samples.clone());
        end = base + extent.end;
        tail = base + source.extent(part.samples.end - 1..part.samples.end).map_or(0, |e| e.end);

        let first = line.pieces.first().map_or(part.from - ticks(origin), |p| p.start - p.media);
        track.shifts.push(first + shift);
        if let Some(last) = line.pieces.last_mut() {
            // Only the last picture can stay, not one that hidden pictures
            // follow.
            if part.hold && last.media + last.end - last.start > ticks(extent.last) {
                last.end = part.to;
            }
        }
        for piece in &line.pieces {
            let media = clock.units(piece.media, timescale) as i64 + base;
            track.play(Played { start: piece.start + shift, end: piece.end + shift, media }, clock);
        }
    }
    if plan.is_verbatim() {
        // The edit list stays as it is, even where it refers to times without
        // samples.
        return Ok(track);
    }
    let stop = track.stop(clock, None)?;
    if stop > end {
        // The last picture stays longer than the samples state.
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

/// Read samples from the file of `movie`, as many at once as lie next to each
/// other. Add them to the digest, show each of them to `look`, one with more
/// than `BLOCK` bytes in pieces, and hand their bytes to `then`.
fn read_samples(
    movie: &Movie,
    samples: impl Iterator<Item = Sample>,
    digest: &mut Digest,
    mut look: impl FnMut(&[u8], bool),
    mut then: impl FnMut(&[u8]) -> R<()>,
) -> R<()> {
    let mut buffer = Vec::new();
    let mut read = |start: u64, sizes: &[u32], bytes: u64| -> R<()> {
        buffer.resize(bytes.min(BLOCK) as usize, 0);
        if bytes > BLOCK {
            // A single sample.
            digest.begin(sizes[0]);
            let mut at = 0;
            while at < bytes {
                let piece = &mut buffer[..(bytes - at).min(BLOCK) as usize];
                movie.read(start + at, piece)?;
                digest.update(piece);
                look(piece, at == 0);
                then(piece)?;
                at += piece.len() as u64;
            }
            return Ok(());
        }
        movie.read(start, &mut buffer)?;
        let mut rest = &buffer[..];
        for &size in sizes {
            let (sample, behind) = rest.split_at(size as usize);
            digest.begin(size);
            digest.update(sample);
            look(sample, true);
            rest = behind;
        }
        then(&buffer)
    };

    let (mut start, mut bytes, mut sizes) = (0, 0, Vec::new());
    for sample in samples {
        if !sizes.is_empty() && (sample.offset != start + bytes || bytes + sample.size as u64 > BLOCK) {
            read(start, &sizes, bytes)?;
            sizes.clear();
        }
        if sizes.is_empty() {
            (start, bytes) = (sample.offset, 0);
        }
        sizes.push(sample.size);
        bytes += sample.size as u64;
    }
    if !sizes.is_empty() {
        read(start, &sizes, bytes)?;
    }
    Ok(())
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
        let (number, samples) =
            sources[block.track].take().filter(|(number, _)| *number == block.part).unwrap_or_else(|| {
                sets.iter_mut().for_each(ParameterSets::begin_input);
                (block.part, plan.source(part).samples.range(part.samples.clone()))
            });
        let samples = sources[block.track].insert((number, samples));
        let samples = samples.1.by_ref().take(block.samples.len());
        read_samples(
            &plan.inputs[part.input],
            samples,
            &mut digests[block.track],
            |sample, is_start| sets.iter_mut().filter(|_| is_start).for_each(|s| s.read(sample)),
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

fn write_failed(e: std::io::Error) -> PErr {
    PErr::new("io_error", "write_failed", format!("failed to write the output: {e}"))
}

fn output_exists(output: &str) -> PErr {
    PErr::new("io_error", "output_exists", format!("output file already exists: {output}"))
}

/// A new file next to the output. It is deleted unless it is put in its place.
struct Temporary {
    path: String,
    file: File,
}

impl Temporary {
    fn create(output: &str) -> R<Temporary> {
        let mut number = 0;
        loop {
            let suffix = if number == 0 { String::new() } else { format!("-{number}") };
            let path = format!("{output}.{}{suffix}.part", std::process::id());
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => return Ok(Temporary { path, file }),
                Err(e) if e.kind() == ErrorKind::AlreadyExists && number < 1000 => number += 1,
                Err(e) => return Err(write_failed(e)),
            }
        }
    }

    fn put_in_place(mut self, output: &str, overwrite: bool) -> R<()> {
        self.file.sync_all().map_err(write_failed)?;
        if !overwrite && Path::new(output).exists() {
            return Err(output_exists(output));
        }
        std::fs::rename(&self.path, output).map_err(write_failed)?;
        self.path.clear();
        Ok(())
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        if !self.path.is_empty() {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Write the file that `plan` describes, check it, and only then give it the
/// name `output`.
pub fn write(plan: &Plan, output: &str, overwrite: bool) -> R<Written> {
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

    let temporary = Temporary::create(output)?;
    let mut out = BufWriter::with_capacity(BLOCK as usize, &temporary.file);
    out.write_all(&front.bytes).map_err(write_failed)?;
    if plan.faststart {
        out.write_all(&moov.bytes).map_err(write_failed)?;
    }
    out.write_all(&data).map_err(write_failed)?;
    let digests = copy(plan, &blocks, &mut out)?;
    if !plan.faststart {
        out.write_all(&moov.bytes).map_err(write_failed)?;
    }
    out.flush().map_err(write_failed)?;
    drop(out);

    let size = front.bytes.len() + moov.bytes.len() + data.len();
    let dropped = [front.dropped, moov.dropped].concat();
    let written = verify::verify(plan, &temporary.path, size as u64 + bytes, &digests, &dropped)?;
    temporary.put_in_place(output, overwrite)?;
    Ok(written)
}

#[cfg(test)]
mod tests;
