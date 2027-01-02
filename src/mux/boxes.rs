//! The boxes of the output: which ones are copied from the first input, which
//! ones are written anew, and which ones are left out.

use super::{entries, is_fine, too_long, Part, Plan, Track, FINE};
use crate::chapters::{self, Mark};
use crate::gapless;
use crate::movie::{body, name, text, u32_at, u64_at, Clock, Movie, Preroll, Runs, Samples};
use crate::{corrupt, parse_boxes_full, BoxFull, R};
use std::ops::Range;

pub(super) struct Boxes {
    pub bytes: Vec<u8>,
    /// Paths of the boxes of the first input that are left out.
    pub dropped: Vec<String>,
}

/// Boxes that describe how a file is arranged, not what it contains.
pub(super) fn is_layout(typ: &[u8; 4]) -> bool {
    matches!(
        typ,
        b"ftyp" | b"styp" | b"moov" | b"mdat" | b"moof" | b"mfra" | b"sidx" | b"ssix" | b"pdin" | b"mvex" | b"free"
            | b"skip" | b"wide" | b"pnot"
    )
}

/// Boxes in `stbl` that are written from the samples.
pub(super) fn is_sample_table(typ: &[u8; 4]) -> bool {
    matches!(
        typ,
        b"stsd" | b"stts" | b"ctts" | b"stss" | b"stsz" | b"stz2" | b"stsc" | b"stco" | b"co64" | b"sdtp"
    )
}

/// The boxes in `b`. `None` if its content is not a list of boxes.
pub(super) fn contents(d: &[u8], b: &BoxFull) -> Option<Vec<BoxFull>> {
    parse_boxes_full(d, b.body_start, b.end).ok()
}

/// Whether `b` is a `meta` box whose items lie at stated positions of the file.
fn states_positions(d: &[u8], b: &BoxFull) -> bool {
    &b.typ == b"meta" && gapless::metadata(d, b).is_some_and(|(_, c)| c.iter().any(|b| &b.typ == b"iloc"))
}

/// Whether `iTunSMPB` says about the output what it says about the input. The
/// sound of both has to consist of the same samples, and of one track.
fn keeps_recording(plan: &Plan) -> bool {
    let is_sound = |track: &&crate::movie::Track| track.kind == "audio";
    let written = plan.tracks.iter().map(|parts| plan.source(&parts[0])).filter(is_sound).count();
    plan.is_verbatim() && written == plan.inputs[0].tracks.iter().filter(is_sound).count()
}

/// The boxes in `b` that are copied one by one, so that a single one can be
/// left out, and where the first one starts. `path` is that of the box around
/// `b`.
pub(super) fn copied_singly(d: &[u8], b: &BoxFull, path: &str) -> Option<(usize, Vec<BoxFull>)> {
    match &b.typ {
        b"meta" if path.ends_with("/udta") => gapless::metadata(d, b),
        b"udta" | b"tref" => Some((b.body_start, contents(d, b)?)),
        b"ilst" if path.ends_with("/udta/meta") => Some((b.body_start, contents(d, b)?)),
        _ => None,
    }
}

/// The box `chpl` with the chapter marks of a movie.
pub(super) fn marks_box(movie: &Movie) -> Option<BoxFull> {
    let of_type = |boxes: &[BoxFull], typ: &[u8; 4]| boxes.iter().find(|b| &b.typ == typ).cloned();
    let inside = || contents(&movie.moov, &of_type(&movie.children, b"udta")?);
    of_type(&movie.children, b"chpl").or_else(|| of_type(&inside()?, b"chpl"))
}

/// The chapter marks of a movie. `None` if they cannot be used.
pub(super) fn marks(movie: &Movie) -> Option<Vec<Mark<'_>>> {
    let Some(b) = marks_box(movie) else { return Some(Vec::new()) };
    chapters::read(body(&movie.moov, &b)).ok().filter(|marks| marks.is_sorted_by_key(|mark| mark.start))
}

/// From when on the output plays each of the inputs, and when in the output
/// this begins and ends, in the units of chapter marks. Each one begins where
/// the one in front of it ends.
pub(super) fn stretches<'a>(plan: &'a Plan) -> impl Iterator<Item = (&'a Movie, u64, Range<u64>)> {
    let units = |time: i128| plan.clock.units(time, chapters::TIMESCALE).max(0) as u64;
    plan.tracks[0].iter().map(move |part| {
        let end = part.at + part.to - part.from;
        (&plan.inputs[part.input], units(part.from), units(part.at)..units(end))
    })
}

/// The content of the box `chpl` of an output that does not play its only
/// input as a whole. A chapter that runs when a part begins, begins with it.
/// `None` if the first input does not have the box, if one of the inputs has
/// marks that cannot be read, or if there are too many of them.
pub(super) fn moved_marks(plan: &Plan) -> Option<Vec<u8>> {
    marks_box(&plan.inputs[0])?;
    let mut all: Vec<Mark> = Vec::new();
    for (movie, from, played) in stretches(plan) {
        for mark in marks(movie)? {
            let start = played.start.saturating_add(mark.start.saturating_sub(from));
            if start >= played.end {
                break;
            }
            // The chapter in front of it would last for no time.
            all.pop_if(|last| last.start >= start);
            all.push(Mark { start, ..mark });
        }
    }
    chapters::written(&all)
}

/// Whether the output has the box `b` of `movie`, but with the chapter marks of
/// all inputs.
pub(super) fn is_rewritten(plan: &Plan, movie: &Movie, b: &BoxFull) -> bool {
    let place = marks_box(movie).map(|b| b.hdr_start);
    &b.typ == b"chpl" && !plan.whole && place == Some(b.hdr_start) && moved_marks(plan).is_some()
}

/// Whether the box `b` would be wrong in the output: it states positions in
/// the input, times of the input, or how many samples the input has.
pub(super) fn is_outdated(plan: &Plan, d: &[u8], b: &BoxFull) -> bool {
    states_positions(d, b)
        || (&b.typ == b"chpl" && !plan.whole)
        || (gapless::is_item(d, b) && !keeps_recording(plan))
}

/// Whether the tracks to which the box `b` in `tref` refers are in the output.
pub(super) fn refers_to_output(plan: &Plan, d: &[u8], b: &BoxFull) -> bool {
    let ids: Vec<u32> = plan.tracks.iter().map(|parts| plan.source(&parts[0]).id).collect();
    body(d, b).chunks_exact(4).all(|id| ids.iter().any(|known| known.to_be_bytes() == id))
}

// ===================== Where the sound begins =====================

/// Whether the output has to state where the sound of a track begins, even if
/// that is the start of the media. Without a complete statement, Apple's
/// software assumes that an encoder has put 2,112 samples in front of the
/// sound of AAC. So what the inputs state must not get lost, and what they
/// leave open stays open.
pub(super) fn states_start(plan: &Plan, parts: &[Part]) -> bool {
    let states = |part: &Part| {
        let track = plan.source(part);
        let extent = track.samples.extent(0..track.samples.count());
        let first = extent.map(|e| plan.clock.ticks(e.first, track.timescale));
        let line = plan.inputs[part.input].timeline(part.track, plan.clock);
        track.has_roll || track.recording.is_some() || line.pieces.first().map(|p| p.media) > first
    };
    let has_samples = parts.iter().any(|part| !part.samples.is_empty());
    !plan.is_verbatim() && has_samples && plan.source(&parts[0]).codec == "aac" && parts.iter().any(states)
}

/// The content of the box `sgpd` that states for all samples of a track of AAC
/// how many samples in front of them a decoder needs. It is the other half of
/// the statement. `None` if the output does not need it, or takes it over from
/// the inputs.
pub(super) fn own_roll(plan: &Plan, parts: &[Part]) -> Option<Vec<u8>> {
    let d = &plan.inputs[0].moov;
    let of_type = |content: &[u8]| content.get(4..8) == Some(b"roll");
    let mut own = plan.source(&parts[0]).stbl.iter().filter(|b| &b.typ == b"sgpd").map(|b| body(d, b));
    let is_assigned = |part: &Part| plan.source(part).groups.iter().any(|g| (&g.typ, g.parameter) == (b"roll", None));
    let is_taken_over = parts.iter().all(is_assigned) && own.any(|d| of_type(d) && is_described_alike(plan, parts, d));
    if is_taken_over || !states_start(plan, parts) {
        return None;
    }
    let needed = |part: &Part| match plan.source(part).preroll(&plan.inputs[part.input].moov) {
        Preroll::Samples(count) => count as i32,
        Preroll::Bytes { .. } => 1,
    };
    let distance = -parts.iter().map(needed).max().unwrap_or(1).max(1) as i16;
    // Version 1: descriptions of 2 bytes, and one of them.
    Some([&[1, 0, 0, 0][..], b"roll", &[0, 0, 0, 2, 0, 0, 0, 1], &distance.to_be_bytes()].concat())
}

// ===================== The front of the file =====================

pub(crate) fn boxed(typ: &[u8; 4], content: &[u8]) -> R<Vec<u8>> {
    let size = u32::try_from(content.len() + 8).map_err(|_| too_long())?;
    Ok([&size.to_be_bytes(), &typ[..], content].concat())
}

/// Whether the structures in the file are those of QuickTime.
pub(super) fn is_quicktime(movie: &Movie) -> R<bool> {
    if let Some(brand) = movie.brand()? {
        return Ok(&brand == b"qt  ");
    }
    // Without a brand, the handler of the media tells: its first field is
    // `mhlr` in QuickTime and 0 in MP4.
    let handler = |t: &crate::movie::Track| {
        let hdlr = t.mdia.iter().find(|b| &b.typ == b"hdlr");
        hdlr.map_or(false, |b| body(&movie.moov, b).get(4..8) == Some(b"mhlr"))
    };
    Ok(movie.tracks.iter().any(handler))
}

/// The `ftyp` box of the output. `negative` states whether the output has
/// negative composition offsets.
pub(super) fn file_type(plan: &Plan, negative: bool) -> R<Vec<u8>> {
    let movie = &plan.inputs[0];
    let quicktime = is_quicktime(movie)?;
    let own = movie.boxes.iter().find(|b| &b.typ == b"ftyp" && b.end - b.body >= 4);
    if let Some(b) = own.filter(|_| !movie.fragmented && (quicktime || !plan.sound)) {
        return boxed(b"ftyp", &movie.read_box(b)?[(b.body - b.start) as usize..]);
    }
    let has = |codec: &str| plan.tracks.iter().any(|parts| plan.source(&parts[0]).codec == codec);
    let mut brands: Vec<&[u8; 4]> = Vec::new();
    if quicktime {
        brands.push(b"qt  ");
    } else {
        if plan.sound {
            brands.push(b"M4A ");
        }
        brands.extend([b"isom", b"iso2"]);
        brands.extend(has("h264").then_some(b"avc1"));
        brands.extend(has("av1").then_some(b"av01"));
        brands.extend(negative.then_some(b"iso4"));
        brands.extend((!plan.sound).then_some(b"mp41"));
    }
    let mut content = [&brands[0][..], &512u32.to_be_bytes()].concat();
    brands.iter().for_each(|brand| content.extend(*brand));
    boxed(b"ftyp", &content)
}

/// `ftyp` and the boxes that are copied to the front of the file.
pub(super) fn front(plan: &Plan, tracks: &[Track]) -> R<Boxes> {
    let movie = &plan.inputs[0];
    let mut front = Boxes { bytes: file_type(plan, has_negative(tracks))?, dropped: Vec::new() };
    for b in movie.boxes.iter().filter(|b| !is_layout(&b.typ)) {
        if !matches!(&b.typ, b"uuid" | b"meta") {
            front.dropped.push(text(&b.typ));
            continue;
        }
        let bytes = movie.read_box(b)?;
        let at = BoxFull { typ: b.typ, hdr_start: 0, body_start: (b.body - b.start) as usize, end: bytes.len() };
        if is_outdated(plan, &bytes, &at) {
            front.dropped.push(name(&bytes, &at));
        } else {
            front.bytes.extend(boxed(&b.typ, body(&bytes, &at))?);
        }
    }
    Ok(front)
}

fn has_negative(tracks: &[Track]) -> bool {
    tracks.iter().any(|t| t.samples.shifts().runs().iter().any(|r| r.1 < 0))
}

/// The header of an `mdat` box for `bytes` bytes.
pub(super) fn data_header(bytes: u64) -> Vec<u8> {
    match u32::try_from(bytes + 8) {
        Ok(size) => [&size.to_be_bytes(), &b"mdat"[..]].concat(),
        Err(_) => [&1u32.to_be_bytes(), &b"mdat"[..], &(bytes + 16).to_be_bytes()].concat(),
    }
}

// ===================== Movie headers =====================

/// The fields of `mvhd`, `tkhd` and `mdhd`. Their times have 32 or 64 bits,
/// depending on the version.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Header<'a> {
    pub flags: u32,
    pub created: u64,
    pub modified: u64,
    /// The timescale; in `tkhd` the number of the track and a reserved field.
    pub middle: &'a [u8],
    pub duration: u64,
    pub rest: &'a [u8],
}

impl Header<'_> {
    pub fn read<'a>(d: &'a [u8], b: &BoxFull) -> R<Header<'a>> {
        let d = body(d, b);
        let wide = d.first() == Some(&1);
        let time = |at| if wide { u64_at(d, at) } else { u32_at(d, at).map(u64::from) };
        let step = if wide { 8 } else { 4 };
        let middle = 4 + 2 * step..4 + 2 * step + if &b.typ == b"tkhd" { 8 } else { 4 };
        let end = middle.end + step;
        let read = || {
            Some(Header {
                flags: u32_at(d, 0)? & 0xFF_FFFF,
                created: time(4)?,
                modified: time(4 + step)?,
                duration: time(middle.end)?,
                middle: d.get(middle)?,
                rest: d.get(end..)?,
            })
        };
        read().ok_or_else(|| corrupt("truncated", &format!("{} ends inside its fields", text(&b.typ))))
    }

    pub fn write(&self) -> Vec<u8> {
        let wide = [self.created, self.modified, self.duration].iter().any(|&t| t > u32::MAX as u64);
        let time = |t: u64| if wide { t.to_be_bytes().to_vec() } else { (t as u32).to_be_bytes().to_vec() };
        let version = (wide as u32) << 24 | self.flags;
        let front = [&version.to_be_bytes()[..], &time(self.created), &time(self.modified), self.middle];
        [&front.concat()[..], &time(self.duration), self.rest].concat()
    }
}

/// The least common multiple of `timescales`, if it fits into its field.
pub(super) fn common(timescales: impl Iterator<Item = u32>) -> Option<u32> {
    u32::try_from(Clock::new(timescales).rate).ok()
}

/// The timescales that the movie of the output can have. The last one is for
/// the case that none of the others states all boundaries of the edit lists.
pub(super) fn movie_timescales(plan: &Plan) -> Vec<u32> {
    let own = plan.inputs[0].timescale;
    if plan.is_verbatim() {
        return vec![own];
    }
    let media = || plan.tracks.iter().map(|parts| plan.source(&parts[0]).timescale);
    let all = || media().chain(plan.inputs.iter().map(|m| m.timescale));
    let fine = common(all()).map(|timescale| timescale * FINE.div_ceil(timescale));
    [Some(own), common(media()), common(all()), fine, all().max()].into_iter().flatten().collect()
}

fn movie_timescale(plan: &Plan, tracks: &[Track]) -> u32 {
    let boundaries = || tracks.iter().flat_map(|t| &t.played).flat_map(|p| [p.start, p.end]);
    // The last edit is a unit longer if a picture without a duration follows.
    let is_short = |timescale| is_fine(timescale) || tracks.iter().all(|t| !t.moment);
    let states_all = |timescale| boundaries().all(|time| plan.clock.is_whole(time, timescale));
    let candidates = movie_timescales(plan);
    let best = candidates.iter().find(|&&timescale| is_short(timescale) && states_all(timescale));
    best.or(candidates.last()).copied().unwrap_or(plan.inputs[0].timescale)
}

/// The entries of the edit list of a track, as length in units of the movie
/// timescale and start in units of the media timescale. `None` if the track
/// plays the same without one, unless it `states_start`.
fn edit_list(
    track: &Track,
    states_start: bool,
    clock: Clock,
    timescale: u32,
    movie_end: i128,
) -> Option<Vec<(u64, i64)>> {
    let extent = track.samples.extent(0..track.samples.count())?;
    if let ([played], false) = (&track.played[..], states_start) {
        let ticks = |units| clock.ticks(units, track.timescale);
        if (played.start, played.end, played.media) == (ticks(extent.first), ticks(extent.end), extent.first) {
            return None;
        }
    }
    let (mut edits, mut at) = (Vec::new(), 0);
    for (number, played) in track.played.iter().enumerate() {
        let start = clock.units(played.start, timescale);
        let mut end = clock.units(played.end, timescale);
        if track.moment && number + 1 == track.played.len() {
            // Not every player shows a picture that appears when the last edit
            // ends. So this one ends a little later.
            let appears = clock.ticks(extent.last - played.media, track.timescale);
            end = start + clock.units_up(appears, timescale) + 1;
        }
        if start > at {
            edits.push(((start - at) as u64, -1));
        }
        if end > start {
            edits.push(((end - start) as u64, played.media));
        }
        at = end;
    }
    if edits.is_empty() {
        // Without an edit list, everything would be played.
        edits.push((clock.units(movie_end, timescale) as u64, -1));
    }
    Some(edits)
}

// ===================== moov =====================

struct Builder<'a> {
    plan: &'a Plan<'a>,
    tracks: &'a [Track],
    /// The `moov` box of the first input.
    d: &'a [u8],
    timescale: u32,
    edits: Vec<Option<Vec<(u64, i64)>>>,
    /// The length of each track, in units of the movie timescale.
    lengths: Vec<u64>,
    quicktime: bool,
    /// Whether the positions of the chunks have 64 bits.
    wide: bool,
    out: Vec<u8>,
    dropped: Vec<String>,
}

/// The `moov` box of the output. The samples in `tracks` state where they lie.
pub(super) fn moov(plan: &Plan, tracks: &[Track], wide: bool) -> R<Boxes> {
    let movie = &plan.inputs[0];
    let clock = plan.clock;
    let timescale = movie_timescale(plan, tracks);
    let movie_end = tracks.iter().flat_map(|t| &t.played).map(|p| p.end).max().unwrap_or(0);
    let (mut edits, mut lengths) = (Vec::new(), Vec::new());
    for (parts, track) in plan.tracks.iter().zip(tracks) {
        let list = match &plan.source(&parts[0]).edits {
            _ if !plan.is_verbatim() => edit_list(track, states_start(plan, parts), clock, timescale, movie_end),
            Some(list) => Some(list.iter().map(|e| (e.segment_duration, e.media_time)).collect()),
            None => None,
        };
        let stated: u64 = list.iter().flatten().map(|e| e.0).sum();
        let played = track.played.iter().map(|p| p.end).max().unwrap_or(0);
        lengths.push(match &list {
            // An entry of length 0 states no length, but plays something.
            Some(list) if list.iter().any(|e| e.0 == 0) => stated.max(clock.units_up(played, timescale) as u64),
            Some(list) if !list.is_empty() => stated,
            _ => clock.units(clock.ticks(track.samples.length(), track.timescale), timescale) as u64,
        });
        edits.push(list);
    }
    let mut b = Builder {
        plan,
        tracks,
        d: &movie.moov,
        timescale,
        edits,
        lengths,
        quicktime: is_quicktime(movie)?,
        wide,
        out: Vec::new(),
        dropped: Vec::new(),
    };
    b.moov(movie)?;
    Ok(Boxes { bytes: b.out, dropped: b.dropped })
}

impl Builder<'_> {
    /// Write a box whose content `fill` writes.
    fn boxed(&mut self, typ: &[u8; 4], fill: impl FnOnce(&mut Self) -> R<()>) -> R<()> {
        let start = self.out.len();
        self.out.extend([0; 4]);
        self.out.extend(typ);
        fill(self)?;
        let size = u32::try_from(self.out.len() - start).map_err(|_| too_long())?;
        self.out[start..start + 4].copy_from_slice(&size.to_be_bytes());
        Ok(())
    }

    fn u32(&mut self, value: u32) {
        self.out.extend(value.to_be_bytes());
    }

    fn table(&mut self, typ: &[u8; 4], version: u32, count: usize, rows: impl FnOnce(&mut Self)) -> R<()> {
        self.boxed(typ, |b| {
            b.u32(version << 24);
            b.u32(u32::try_from(count).map_err(|_| too_long())?);
            rows(b);
            Ok(())
        })
    }

    fn moov(&mut self, movie: &Movie) -> R<()> {
        self.boxed(b"moov", |b| {
            let mut number = 0;
            for child in &movie.children {
                match &child.typ {
                    b"mvhd" => {
                        let timescale = b.timescale.to_be_bytes();
                        let duration = b.lengths.iter().copied().max().unwrap_or(0);
                        let header = Header::read(b.d, child)?;
                        b.header(b"mvhd", Header { middle: &timescale, duration, ..header })?;
                    }
                    b"trak" => {
                        let index = b.plan.tracks.iter().position(|parts| parts[0].track == number);
                        number += 1;
                        index.map_or(Ok(()), |index| b.trak(index))?;
                    }
                    _ => b.carry(child, "moov")?,
                }
            }
            Ok(())
        })
    }

    fn header(&mut self, typ: &[u8; 4], header: Header) -> R<()> {
        self.boxed(typ, |b| {
            b.out.extend(header.write());
            Ok(())
        })
    }

    /// Copy a box as it is, except for what would be wrong in the output.
    fn carry(&mut self, child: &BoxFull, path: &str) -> R<()> {
        if is_layout(&child.typ) {
            return Ok(());
        }
        let d = self.d;
        let children = copied_singly(d, child, path);
        let path = format!("{path}/{}", name(d, child));
        if is_rewritten(self.plan, &self.plan.inputs[0], child) {
            let content = moved_marks(self.plan).unwrap_or_default();
            return self.boxed(b"chpl", |b| {
                b.out.extend(content);
                Ok(())
            });
        }
        if is_outdated(self.plan, d, child) {
            self.dropped.push(path);
            return Ok(());
        }
        if let Some((first, children)) = children {
            let (start, end) = (self.out.len(), children.last().map_or(first, |b| b.end));
            self.boxed(&child.typ, |b| {
                b.out.extend(&d[child.body_start..first]);
                for inner in &children {
                    if &child.typ == b"tref" && !refers_to_output(b.plan, d, inner) {
                        b.dropped.push(format!("{path}/{}", name(d, inner)));
                    } else {
                        b.carry(inner, &path)?;
                    }
                }
                // QuickTime can end `udta` with four zero bytes.
                b.out.extend(&d[end..child.end]);
                Ok(())
            })?;
            if &child.typ == b"tref" && self.out.len() == start + 8 {
                self.out.truncate(start);
            }
            return Ok(());
        }
        self.boxed(&child.typ, |b| {
            b.out.extend(body(d, child));
            Ok(())
        })
    }

    fn trak(&mut self, index: usize) -> R<()> {
        let part = &self.plan.tracks[index][0];
        let source = self.plan.source(part);
        let path = format!("moov/trak[{}]", part.track);
        self.boxed(b"trak", |b| {
            for child in &source.trak {
                match &child.typ {
                    b"tkhd" => {
                        let header = Header::read(b.d, child)?;
                        // The only track of a sound file must not be one that
                        // players skip: enabled, and part of the movie.
                        let flags = header.flags | if b.plan.sound { 3 } else { 0 };
                        b.header(b"tkhd", Header { flags, duration: b.lengths[index], ..header })?;
                        b.edits(index)?;
                    }
                    b"edts" => {
                        let others = contents(b.d, child).unwrap_or_default();
                        let others = others.iter().filter(|c| &c.typ != b"elst" && !is_layout(&c.typ));
                        let names = others.map(|c| format!("{path}/edts/{}", name(b.d, c)));
                        b.dropped.extend(names);
                    }
                    b"mdia" => b.mdia(index, &format!("{path}/mdia"))?,
                    _ => b.carry(child, &path)?,
                }
            }
            Ok(())
        })
    }

    fn edits(&mut self, index: usize) -> R<()> {
        let plan = self.plan;
        let source = plan.source(&plan.tracks[index][0]);
        let Some(edits) = std::mem::take(&mut self.edits[index]) else {
            return Ok(());
        };
        if plan.is_verbatim() {
            let edts = source.trak.iter().find(|b| &b.typ == b"edts").and_then(|b| contents(self.d, b));
            let elst = edts.into_iter().flatten().find(|b| &b.typ == b"elst");
            return self.boxed(b"edts", |b| elst.map_or(Ok(()), |elst| b.carry(&elst, "")));
        }
        let wide = edits.iter().any(|e| e.0 > u32::MAX as u64 || e.1 > i32::MAX as i64);
        self.boxed(b"edts", |b| {
            b.table(b"elst", wide as u32, edits.len(), |b| {
                for (length, media) in edits {
                    if wide {
                        b.out.extend(length.to_be_bytes());
                        b.out.extend(media.to_be_bytes());
                    } else {
                        b.u32(length as u32);
                        b.u32(media as i32 as u32);
                    }
                    b.u32(0x0001_0000);
                }
            })
        })
    }

    fn mdia(&mut self, index: usize, path: &str) -> R<()> {
        let source = self.plan.source(&self.plan.tracks[index][0]);
        self.boxed(b"mdia", |b| {
            for child in &source.mdia {
                match &child.typ {
                    b"mdhd" => {
                        let duration = b.tracks[index].samples.length() as u64;
                        let header = Header::read(b.d, child)?;
                        b.header(b"mdhd", Header { duration, ..header })?;
                    }
                    b"minf" => b.boxed(b"minf", |b| {
                        for child in &source.minf {
                            match &child.typ {
                                b"stbl" => b.stbl(index, &format!("{path}/minf/stbl"))?,
                                _ => b.carry(child, &format!("{path}/minf"))?,
                            }
                        }
                        Ok(())
                    })?,
                    _ => b.carry(child, path)?,
                }
            }
            Ok(())
        })
    }

    fn stbl(&mut self, index: usize, path: &str) -> R<()> {
        let plan = self.plan;
        let parts = &plan.tracks[index];
        let source = plan.source(&parts[0]);
        let samples = &self.tracks[index].samples;
        self.boxed(b"stbl", |b| {
            b.out.extend(entries::merged(plan, parts, samples));
            b.tables(samples)?;
            for child in &source.stbl {
                let path = format!("{path}/{}", name(b.d, child));
                match &child.typ {
                    b"cslg" if !plan.is_verbatim() => b.composition(samples)?,
                    typ if is_sample_table(typ) || is_layout(typ) => {}
                    // They contain positions in the input.
                    b"saiz" | b"saio" => b.dropped.push(path),
                    b"sgpd" | b"sbgp" if !plan.is_verbatim() => {}
                    _ if plan.is_verbatim() => b.boxed(&child.typ, |b| {
                        b.out.extend(body(b.d, child));
                        Ok(())
                    })?,
                    // They refer to numbers of samples.
                    _ => b.dropped.push(path),
                }
            }
            if !plan.is_verbatim() {
                b.groups(parts, path)?;
            }
            Ok(())
        })
    }

    /// The tables that state the samples.
    fn tables(&mut self, samples: &Samples) -> R<()> {
        let pairs = |b: &mut Self, runs: &[(u32, u32)]| {
            for &(count, value) in runs {
                b.u32(count);
                b.u32(value);
            }
        };
        let durations = samples.durations().runs();
        self.table(b"stts", 0, durations.len(), |b| pairs(b, durations))?;

        let shifts: Vec<(u32, u32)> = samples.shifts().runs().iter().map(|r| (r.0, r.1 as u32)).collect();
        if shifts.iter().any(|r| r.1 != 0) {
            // QuickTime knows version 0 only, with signed values.
            let negative = shifts.iter().any(|r| (r.1 as i32) < 0);
            self.table(b"ctts", (negative && !self.quicktime) as u32, shifts.len(), |b| pairs(b, &shifts))?;
        }

        let syncs = samples.syncs().runs();
        if syncs.iter().any(|r| !r.1) {
            let count = syncs.iter().filter(|r| r.1).map(|r| r.0 as usize).sum();
            self.table(b"stss", 0, count, |b| {
                let mut number = 1;
                for &(count, sync) in syncs {
                    if sync {
                        (number..number + count).for_each(|number| b.u32(number));
                    }
                    number += count;
                }
            })?;
        }

        let depends = samples.dependencies();
        if depends.runs().iter().any(|r| r.1 != 0) {
            self.boxed(b"sdtp", |b| {
                b.u32(0);
                b.out.extend(depends.from(0));
                Ok(())
            })?;
        }

        let sizes = samples.sizes();
        let uniform = match sizes.runs() {
            [(_, size)] => *size,
            _ => 0,
        };
        self.boxed(b"stsz", |b| {
            b.u32(0);
            b.u32(uniform);
            b.u32(samples.count() as u32);
            if uniform == 0 {
                b.out.extend(sizes.from(0).flat_map(u32::to_be_bytes));
            }
            Ok(())
        })?;

        let chunks = samples.chunks();
        let mut runs: Vec<[u32; 3]> = Vec::new();
        for (i, chunk) in chunks.iter().enumerate() {
            let end = chunks.get(i + 1).map_or(samples.count(), |next| next.first);
            let (count, entry) = ((end - chunk.first) as u32, chunk.entry + 1);
            if runs.last().map_or(true, |last| last[1..] != [count, entry]) {
                runs.push([i as u32 + 1, count, entry]);
            }
        }
        self.table(b"stsc", 0, runs.len(), |b| runs.iter().flatten().for_each(|&value| b.u32(value)))?;
        if self.wide {
            self.table(b"co64", 0, chunks.len(), |b| b.out.extend(chunks.iter().flat_map(|c| c.offset.to_be_bytes())))
        } else {
            self.table(b"stco", 0, chunks.len(), |b| chunks.iter().for_each(|c| b.u32(c.offset as u32)))
        }
    }

    /// `cslg`: the range of the composition offsets and times.
    fn composition(&mut self, samples: &Samples) -> R<()> {
        let values = composition_range(samples);
        let wide = values.iter().any(|&v| i32::try_from(v).is_err());
        self.boxed(b"cslg", |b| {
            b.u32((wide as u32) << 24);
            for value in values {
                match wide {
                    true => b.out.extend(value.to_be_bytes()),
                    false => b.u32(value as i32 as u32),
                }
            }
            Ok(())
        })
    }

    /// The sample groups of a track that does not have the sample numbers of
    /// its inputs.
    fn groups(&mut self, parts: &[Part], path: &str) -> R<()> {
        let plan = self.plan;
        let source = plan.source(&parts[0]);
        let own_roll = own_roll(plan, parts);
        let is_replaced = |typ: &[u8]| own_roll.is_some() && typ == b"roll";
        let mut described = Vec::new();
        for b in source.stbl.iter().filter(|b| &b.typ == b"sgpd") {
            let content = body(self.d, b);
            if content.get(4..8).is_some_and(is_replaced) {
                continue;
            }
            if is_described_alike(plan, parts, content) {
                self.boxed(b"sgpd", |b| {
                    b.out.extend(content);
                    Ok(())
                })?;
                described.push(content[4..8].to_vec());
            } else {
                self.dropped.push(format!("{path}/{}", name(self.d, b)));
            }
        }
        if let Some(content) = &own_roll {
            self.boxed(b"sgpd", |b| {
                b.out.extend(content);
                Ok(())
            })?;
            let count = parts.iter().map(|part| part.samples.len()).sum::<usize>();
            self.assignment(b"roll", None, &[(count as u32, 1)])?;
        }
        for (typ, parameter) in group_types(plan, parts).into_iter().filter(|(typ, _)| !is_replaced(typ)) {
            if !described.iter().any(|d| d[..] == typ) {
                if source.groups.iter().any(|g| (g.typ, g.parameter) == (typ, parameter)) {
                    self.dropped.push(format!("{path}/sbgp({})", text(&typ)));
                }
                continue;
            }
            let mut all = Runs::default();
            for part in parts {
                let group = plan.source(part).groups.iter().find(|g| (g.typ, g.parameter) == (typ, parameter));
                match group {
                    Some(group) => all.append(&group.descriptions, &part.samples),
                    None => all.push(part.samples.len() as u32, 0),
                }
            }
            self.assignment(&typ, parameter, all.runs())?;
        }
        Ok(())
    }

    /// `sbgp`: which description applies to each sample.
    fn assignment(&mut self, typ: &[u8; 4], parameter: Option<u32>, runs: &[(u32, u32)]) -> R<()> {
        self.boxed(b"sbgp", |b| {
            b.u32((parameter.is_some() as u32) << 24);
            b.out.extend(typ);
            parameter.into_iter().for_each(|p| b.u32(p));
            b.u32(runs.len() as u32);
            for &(count, number) in runs {
                b.u32(count);
                b.u32(number);
            }
            Ok(())
        })
    }
}

/// The fields of `cslg`: the constant that makes all composition offsets
/// positive, the least and the greatest of them, and when the media starts
/// and ends.
pub(super) fn composition_range(samples: &Samples) -> [i64; 5] {
    let shifts = || samples.shifts().runs().iter().map(|r| r.1 as i64);
    let (least, greatest) = (shifts().min().unwrap_or(0), shifts().max().unwrap_or(0));
    let (first, end) = samples.extent(0..samples.count()).map_or((0, 0), |e| (e.first, e.end));
    [(-least).max(0), least, greatest, first, end]
}

/// The sample groups of all parts of a track: type and parameter.
pub(super) fn group_types(plan: &Plan, parts: &[Part]) -> Vec<([u8; 4], Option<u32>)> {
    let mut types: Vec<_> = parts.iter().flat_map(|p| &plan.source(p).groups).map(|g| (g.typ, g.parameter)).collect();
    types.sort();
    types.dedup();
    types
}

/// Whether the descriptions `content` of a sample group, the content of an
/// `sgpd` box, are valid for all parts of a track.
fn is_described_alike(plan: &Plan, parts: &[Part], content: &[u8]) -> bool {
    // From version 2 on, a sample without an assignment can have a
    // description as well.
    if content.len() < 8 || content[0] > 1 {
        return false;
    }
    let assignment = format!("/sbgp({})", name_of_group(content));
    parts.iter().all(|part| {
        let movie = &plan.inputs[part.input];
        let mut same = plan.source(part).stbl.iter().filter(|b| &b.typ == b"sgpd").map(|b| body(&movie.moov, b));
        let mut ignored = movie.ignored.iter().filter(|(track, _)| *track == Some(part.track));
        same.all(|other| other.get(4..8) != content.get(4..8) || other == content)
            && !ignored.any(|(_, path)| path.ends_with(&assignment))
    })
}

fn name_of_group(content: &[u8]) -> String {
    text(&[content[4], content[5], content[6], content[7]])
}
