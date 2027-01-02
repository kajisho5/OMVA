//! A movie that consists of the bytes of another one and of new tracks. No
//! file contains it: it exists only to be read by the writer, which copies
//! tracks and does nothing else. The rules are those of the convert
//! specification, §7.

use super::boxes::{boxed, contents, is_quicktime, Header};
use crate::input::{Input, Source};
use crate::h264::{ColorInfo, Config};
use crate::movie::{find, name, u32_at, Movie, Samples, Track};
use crate::reshape::Orientation;
use crate::{gapless, parse_boxes_full, unsupported, BoxFull, R};

/// A track whose samples are new. The writer states how long it is.
pub struct NewTrack {
    pub place: Place,
    /// The only sample entry.
    pub entry: Vec<u8>,
    pub timescale: u32,
    /// Their positions count from the start of the new data.
    pub samples: Samples,
    /// Lengths in units of the movie timescale, and media times or -1. Empty if
    /// the movie plays the media from its start to its end.
    pub edits: Vec<(u64, i64)>,
    /// Further boxes in `stbl`.
    pub groups: Vec<u8>,
}

pub enum Place {
    /// That of the track with this number, whose name, language and so on it
    /// takes over.
    Of(usize),
    /// Behind all others, as subtitles in this language.
    Subtitles { language: [u8; 3], area: Area },
}

/// A part of the picture, as it is shown.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Area {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// What becomes of the place of the pictures and of everything that lies on them, once
/// the pictures have another size or are turned.
#[derive(Debug, Clone, Copy)]
pub struct Resize {
    pub track: usize,
    /// How much wider and higher everything becomes, as it is shown.
    pub factors: (f64, f64),
    /// How much larger texts become if that is not the same in both directions. They keep
    /// their shape, and only their boxes get another one.
    pub texts: f64,
    /// How far everything moves after that.
    pub shift: (f64, f64),
    /// The new size of the stored pictures, whose samples are square. `None` if they stay,
    /// and only the movie turns them in another way.
    pub size: Option<(u32, u32)>,
    /// How the movie has to turn them from now on.
    pub orientation: Orientation,
}

impl Resize {
    /// The new place of an area.
    pub fn area(&self, area: Area) -> Area {
        let (across, down) = self.factors;
        Area { x: area.x * across + self.shift.0, y: area.y * down + self.shift.1, width: area.width * across, height: area.height * down }
    }

    /// The box `tkhd` of the track `index`, for the new size. `None` if the old one
    /// remains, because nothing of the track is seen.
    fn header(&self, movie: &Movie, index: usize) -> R<Option<Vec<u8>>> {
        let track = &movie.tracks[index];
        let (Some(b), Some((matrix, width, height))) = (find(&track.trak, b"tkhd"), movie.display(index)) else {
            return Ok(None);
        };
        let is_own = index == self.track;
        if !is_own && (width <= 0.0 || height <= 0.0) {
            return Ok(None);
        }
        let [a, b_, u, c, d, v, x, y, w] = matrix;
        let (across, down) = self.factors;
        let mut placed = [a * across, b_ * down, c * across, d * down, x * across + self.shift.0, y * down + self.shift.1];
        let mut size = (width, height);
        let (wide, high) = scales(&matrix);
        let is_even = (across / down - 1.0).abs() <= 0.01;
        if wide > 0.0 && high > 0.0 && (is_own || !is_even) {
            let (new, orientation) = if is_own {
                size = self.size.map_or(size, |(width, height)| (width as f64, height as f64));
                // A header without a size says only where the pictures begin.
                let new = area_of(movie, index).map(|old| self.area(old)).unwrap_or_else(|| {
                    let (width, height) = self.orientation.size((size.0 * high, size.1 * high));
                    let begins = |to: f64, at: f64, length: f64| if to < 0.0 { at - length } else { at };
                    let (x, y) = (begins(a + c, placed[4], width), begins(b_ + d, placed[5], height));
                    Area { x, y, width, height }
                });
                (new, self.orientation)
            } else {
                let message = "another shape of the pictures would distort a track whose matrix turns it by another angle than a right one";
                let orientation = orientation_of(&matrix).ok_or_else(|| unsupported("unsupported_format", message))?;
                (area_of(movie, index).map_or(Area { x: 0.0, y: 0.0, width, height }, |old| self.area(old)), orientation)
            };
            let (wide, high) = match (is_own, self.size) {
                // Stored pictures of a new size are larger or smaller themselves, so the matrix
                // does not have to be. And they have their shape themselves, so it must not
                // change that.
                (true, Some(_)) => (high, high),
                (true, None) => (wide, high),
                (false, _) => (wide * self.texts, high * self.texts),
            };
            if !is_own {
                let (width, height) = orientation.size((new.width, new.height));
                size = (width / wide, height / high);
            }
            let Orientation { is_turned, is_mirrored } = orientation;
            let signed = |scale: f64, is_mirrored: bool| if is_mirrored { -scale } else { scale };
            let (wide, high) = (signed(wide, is_mirrored.0), signed(high, is_mirrored.1));
            let begins = |scale: f64, start: f64, length: f64| if scale < 0.0 { start + length } else { start };
            let (to_right, to_bottom) = if is_turned { (high, wide) } else { (wide, high) };
            let start = [begins(to_right, new.x, new.width), begins(to_bottom, new.y, new.height)];
            let [a, b, c, d] = if is_turned { [0.0, wide, high, 0.0] } else { [wide, 0.0, 0.0, high] };
            placed = [a, b, c, d, start[0], start[1]];
        }
        if (u, v, w) != (0.0, 0.0, 1.0) {
            return Err(unsupported("unsupported_format", "the matrix of a track does more than to move, turn and scale it"));
        }
        let mut header = movie.moov[b.hdr_start..b.end].to_vec();
        // These fields are the last ones.
        let fields = [&matrix_fields(own_matrix(movie, placed)?)[..], &fixed(size.0), &fixed(size.1)].concat();
        if let Some(at) = header.len().checked_sub(fields.len()) {
            header[at..].copy_from_slice(&fields);
        }
        Ok(Some(header))
    }
}

pub struct Composed {
    pub movie: Movie,
    /// Paths of the boxes of the other movie that say something about a track
    /// that has been replaced.
    pub left_out: Vec<String>,
}

/// Whether [`compose`] can add to the file of this movie.
pub fn is_plain(movie: &Movie) -> R<bool> {
    let Some(last) = movie.boxes.last() else { return Ok(false) };
    // A size of 0 means that the box goes on up to the end of the file.
    let mut size = [0; 4];
    movie.read(last.start, &mut size)?;
    Ok(!movie.fragmented && size != [0; 4])
}

/// The movie `movie`, which `is_plain`, with the new tracks. `data` contains
/// their samples. `to_quicktime` makes a QuickTime file of an MP4 file, which has no names
/// for some codecs.
pub fn compose(movie: &Movie, data: Input, tracks: &[NewTrack], resize: Option<&Resize>, to_quicktime: bool) -> R<Composed> {
    let end = movie.boxes.last().map_or(0, |b| b.end);
    // The size of `mdat` has 64 bits.
    let origin = end + 16;
    let is_renamed = to_quicktime && !is_quicktime(movie)?;
    let quicktime = is_renamed || is_quicktime(movie)?;
    let (mut d, mut left_out) = (movie.moov.clone(), Vec::new());
    let place = |index| tracks.iter().find(|new| matches!(new.place, Place::Of(place) if place == index));
    if (0..movie.tracks.len()).any(|index| place(index).is_some()) {
        for (at, path) in outdated(movie, |index| place(index).is_some()) {
            // Boxes of this type mean nothing, and the writer leaves them out.
            d[at + 4..at + 8].copy_from_slice(b"free");
            left_out.push(path);
        }
    }

    // Version 1 of a description of sound is another structure in QuickTime.
    if let Some(index) = movie.tracks.iter().position(|track| is_renamed && track.kind == "audio" && track.stsd_version > 0) {
        if place(index).is_none() {
            let message = format!("the sound of track {index} is described in a way that only MP4 files have, and the new codec needs a QuickTime file");
            return Err(unsupported("unsupported_combination", &message));
        }
    }

    let mut ids: Vec<u32> = movie.tracks.iter().map(|track| track.id).collect();
    let mut added = Vec::new();
    for new in tracks {
        if let Place::Subtitles { language, area } = new.place {
            let greatest = ids.iter().copied().max().unwrap_or(0);
            let id = greatest.checked_add(1).or_else(|| (1..=greatest).find(|id| !ids.contains(id)));
            let id = id.ok_or_else(|| unsupported("unsupported_format", "the file has no number left for a track"))?;
            ids.push(id);
            added.extend(subtitle_track(movie, new, id, language, area, origin, quicktime)?);
        }
    }

    let last = movie.children.iter().rposition(|b| &b.typ == b"trak");
    let (mut content, mut number) = (Vec::new(), 0);
    for (i, child) in movie.children.iter().enumerate() {
        match &child.typ {
            b"mvhd" => {
                let mut header = d[child.hdr_start..child.end].to_vec();
                // The last field is the number for a next track.
                if let Some(next) = header.last_chunk_mut::<4>() {
                    let greatest = ids.iter().copied().max().unwrap_or(0);
                    *next = u32::from_be_bytes(*next).max(greatest.saturating_add(1)).to_be_bytes();
                }
                content.extend(header);
            }
            b"trak" => {
                let header = resize.map(|resize| resize.header(movie, number)).transpose()?.flatten();
                let is_resized = resize.is_some_and(|resize| resize.track == number && resize.size.is_some());
                let (track, new) = (&movie.tracks[number], place(number));
                match (&new, &header) {
                    (None, None) => content.extend(&d[child.hdr_start..child.end]),
                    _ => {
                        let changes = Changes { new, header, is_resized, origin, quicktime };
                        content.extend(changes.apply(&d, track, &mut left_out, number)?);
                    }
                }
                number += 1;
            }
            _ => content.extend(&d[child.hdr_start..child.end]),
        }
        if Some(i) == last {
            content.extend(&added);
        }
    }

    let header = [&1u32.to_be_bytes(), &b"mdat"[..], &(data.length() + 16).to_be_bytes()].concat();
    let mut pieces = Vec::new();
    let mut at = 0;
    for b in movie.boxes.iter().filter(|b| &b.typ == b"moov" || is_renamed && &b.typ == b"ftyp") {
        pieces.extend([movie.input().part(at..b.start + 4), b"free".to_vec().into()]);
        at = b.start + 8;
    }
    pieces.extend([movie.input().part(at..end), header.into(), data]);
    if is_renamed {
        pieces.push(boxed(b"ftyp", b"qt  \0\0\x02\0qt  ")?.into());
    }
    pieces.push(boxed(b"moov", &content)?.into());
    let mut composed = Movie::read_input(Input::joined(pieces))?;
    composed.foreign = movie.foreign.clone();
    Ok(Composed { movie: composed, left_out })
}

/// What states something about the sound of a track that is replaced: the
/// positions and paths of the boxes.
fn outdated(movie: &Movie, is_replaced: impl Fn(usize) -> bool) -> Vec<(usize, String)> {
    let is_replaced = |index: usize| movie.tracks[index].kind == "audio" && is_replaced(index);
    if !(0..movie.tracks.len()).any(is_replaced) {
        return Vec::new();
    }
    let d = &movie.moov;
    let mut found = Vec::new();
    let inside = |b: &BoxFull| contents(d, b).unwrap_or_default();
    let of_type = |boxes: &[BoxFull], typ: &[u8; 4]| boxes.iter().filter(|b| &b.typ == typ).cloned().collect::<Vec<_>>();
    for (index, track) in movie.tracks.iter().enumerate().filter(|(index, _)| is_replaced(*index)) {
        let loudness = of_type(&track.trak, b"udta").iter().flat_map(|b| of_type(&inside(b), b"ludt")).collect::<Vec<_>>();
        found.extend(loudness.iter().map(|b| (b.hdr_start, format!("moov/trak[{index}]/udta/ludt"))));
    }
    let metadata = of_type(&movie.children, b"udta").iter().flat_map(|b| of_type(&inside(b), b"meta")).collect::<Vec<_>>();
    let lists = metadata.iter().flat_map(|b| of_type(&gapless::metadata(d, b).unwrap_or_default().1, b"ilst"));
    for item in lists.flat_map(|b| inside(&b)) {
        let Some(own) = gapless::item_name(d, &item) else { continue };
        let is_gain = own.get(..11).is_some_and(|start| start.eq_ignore_ascii_case(b"replaygain_"));
        if is_gain || own == b"iTunSMPB" || own == b"iTunNORM" {
            found.push((item.hdr_start, format!("moov/udta/meta/ilst/{}", name(d, &item))));
        }
    }
    found
}

/// The number of tracks of `movie` that are not replaced, and how many of them
/// the composed movie has unchanged. Their samples lie at the same positions,
/// so they are the same if their tables are.
pub fn unchanged(movie: &Movie, composed: &Movie, is_replaced: impl Fn(usize) -> bool) -> (usize, usize) {
    let entries = |movie: &Movie, track: &Track| {
        track.entries.iter().map(|entry| movie.moov[entry.1.clone()].to_vec()).collect::<Vec<_>>()
    };
    let is_same = |index: usize| {
        let (a, b) = (&movie.tracks[index], &composed.tracks[index]);
        let is_described_alike = (a.id, a.handler, a.timescale) == (b.id, b.handler, b.timescale);
        is_described_alike
            && (&a.samples, &a.edits, &a.groups, &a.recording) == (&b.samples, &b.edits, &b.groups, &b.recording)
            && entries(movie, a) == entries(composed, b)
    };
    let kept = || (0..movie.tracks.len()).filter(|&index| !is_replaced(index));
    (kept().count(), kept().take_while(|&index| index < composed.tracks.len() && is_same(index)).count())
}

// ===================== The boxes of a track =====================

pub(crate) fn full(typ: &[u8; 4], content: &[u8]) -> R<Vec<u8>> {
    boxed(typ, &[&[0; 4], content].concat())
}

/// `edts` for the edit list of a new track. Nothing if it needs none.
pub(super) fn edts(new: &NewTrack) -> R<Vec<u8>> {
    if new.edits.is_empty() {
        return Ok(Vec::new());
    }
    let mut rows = (new.edits.len() as u32).to_be_bytes().to_vec();
    let is_wide = new.edits.iter().any(|e| e.0 > u32::MAX as u64 || e.1 > i32::MAX as i64);
    for &(length, media) in &new.edits {
        match is_wide {
            true => rows.extend([length.to_be_bytes(), media.to_be_bytes()].concat()),
            false => rows.extend([(length as u32).to_be_bytes(), (media as i32).to_be_bytes()].concat()),
        }
        rows.extend([0, 1, 0, 0]);
    }
    boxed(b"edts", &boxed(b"elst", &[&[is_wide as u8, 0, 0, 0], &rows[..]].concat())?)
}

/// `stbl` for the samples of a new track, whose data begins at `origin`.
pub(super) fn stbl(new: &NewTrack, origin: u64, quicktime: bool) -> R<Vec<u8>> {
    let samples = &new.samples;
    let words = |values: &[u32]| values.iter().flat_map(|value| value.to_be_bytes()).collect::<Vec<u8>>();
    let durations = samples.durations().runs();
    let rows: Vec<u32> = durations.iter().flat_map(|&(count, duration)| [count, duration]).collect();
    let shifts = samples.shifts().runs();
    let offsets: Vec<u32> = shifts.iter().flat_map(|&(count, shift)| [count, shift as u32]).collect();
    let chunks = samples.chunks();
    let ends = chunks.iter().skip(1).map(|chunk| chunk.first).chain([samples.count()]);
    let counts = chunks.iter().zip(ends).enumerate();
    let runs: Vec<u32> = counts.flat_map(|(i, (chunk, end))| [i as u32 + 1, (end - chunk.first) as u32, 1]).collect();
    let positions: Vec<u8> = chunks.iter().flat_map(|chunk| (origin + chunk.offset).to_be_bytes()).collect();
    let count = u32::try_from(samples.count()).map_err(|_| super::too_long())?;
    let sizes = match samples.sizes().runs() {
        // An hour of uncompressed sound has more than a hundred million samples.
        &[(_, size)] if size > 0 => words(&[size, count]),
        _ => [words(&[0, count]), words(&samples.sizes().from(0).collect::<Vec<_>>())].concat(),
    };
    // An entry of version 1, for sound with more than 65535 samples a second, needs a
    // box of version 1 around it. In QuickTime, this version means something else, and its
    // entries for packets have -2 where those of MP4 have 0.
    let version = (!quicktime && new.entry.get(16..18) == Some(&[0, 1]) && new.entry.get(28..30) == Some(&[0, 0])) as u8;
    let content = [
        boxed(b"stsd", &[&[version, 0, 0, 0], &words(&[1])[..], &new.entry].concat())?,
        full(b"stts", &[words(&[durations.len() as u32]), words(&rows)].concat())?,
        match shifts.iter().all(|run| run.1 == 0) {
            true => Vec::new(),
            // In version 1 the offsets have a sign. QuickTime knows version 0 only, where they
            // always have one.
            false => {
                let version = u8::from(!quicktime && shifts.iter().any(|run| run.1 < 0));
                boxed(b"ctts", &[&[version, 0, 0, 0], &words(&[shifts.len() as u32])[..], &words(&offsets)].concat())?
            }
        },
        match samples.syncs().runs().iter().all(|run| run.1) {
            // Without this box, decoding can begin with every sample.
            true => Vec::new(),
            false => {
                let syncs: Vec<u32> = (1..).zip(samples.iter()).filter(|(_, sample)| sample.sync).map(|(number, _)| number).collect();
                full(b"stss", &[words(&[syncs.len() as u32]), words(&syncs)].concat())?
            }
        },
        full(b"stsc", &[words(&[chunks.len() as u32]), words(&runs)].concat())?,
        full(b"stsz", &sizes)?,
        full(b"co64", &[words(&[chunks.len() as u32]), positions].concat())?,
        new.groups.clone(),
    ];
    boxed(b"stbl", &content.concat())
}

/// What is new in a track that the movie has already.
struct Changes<'a> {
    /// Other samples.
    new: Option<&'a NewTrack>,
    /// Another box `tkhd`.
    header: Option<Vec<u8>>,
    /// Whether its pictures have another size.
    is_resized: bool,
    /// Where the data of new samples begins.
    origin: u64,
    /// Whether the movie is a QuickTime file.
    quicktime: bool,
}

impl Changes<'_> {
    /// The box `trak` of the track `track`, the one with the number `index`, whose
    /// movie has the `moov` box `d`.
    fn apply(&self, d: &[u8], track: &Track, left_out: &mut Vec<String>, index: usize) -> R<Vec<u8>> {
        let copy = |b: &BoxFull| d[b.hdr_start..b.end].to_vec();
        let mut trak = Vec::new();
        for b in &track.trak {
            match (&b.typ, self.new) {
                (b"tkhd", new) => {
                    trak.extend(self.header.clone().unwrap_or_else(|| copy(b)));
                    trak.extend(new.map(edts).transpose()?.unwrap_or_default());
                }
                (b"edts", Some(_)) => {}
                (b"mdia", Some(new)) => trak.extend(self.media(d, track, new)?),
                // The sizes with which QuickTime can show the track.
                (b"tapt", _) if self.is_resized => left_out.push(format!("moov/trak[{index}]/tapt")),
                _ => trak.extend(copy(b)),
            }
        }
        boxed(b"trak", &trak)
    }

    /// The box `mdia` with other samples.
    fn media(&self, d: &[u8], track: &Track, new: &NewTrack) -> R<Vec<u8>> {
        let copy = |b: &BoxFull| d[b.hdr_start..b.end].to_vec();
        let mut minf = Vec::new();
        for b in &track.minf {
            minf.extend(if &b.typ == b"stbl" { stbl(new, self.origin, self.quicktime)? } else { copy(b) });
        }
        let mut mdia = Vec::new();
        for b in &track.mdia {
            mdia.extend(match &b.typ {
                b"mdhd" => boxed(b"mdhd", &Header { middle: &new.timescale.to_be_bytes(), ..Header::read(d, b)? }.write())?,
                b"minf" => boxed(b"minf", &minf)?,
                _ => copy(b),
            });
        }
        boxed(b"mdia", &mdia)
    }
}

pub(super) fn fixed(value: f64) -> [u8; 4] {
    ((value * 65536.0).round() as i32).to_be_bytes()
}

/// The fields of a matrix whose third column is that of all matrices which only
/// move, turn and scale.
pub(super) fn matrix_fields([a, b, c, d, x, y]: [f64; 6]) -> Vec<u8> {
    let [a, b, c, d, x, y] = [a, b, c, d, x, y].map(fixed);
    [a, b, [0; 4], c, d, [0; 4], x, y, (1i32 << 30).to_be_bytes()].concat()
}

/// The fields of `tkhd` behind the duration, up to the matrix: 8 reserved
/// bytes, the layer, and the alternate group.
fn layer_and_group(movie: &Movie, track: &Track) -> Option<(u32, i16, i16)> {
    let header = Header::read(&movie.moov, find(&track.trak, b"tkhd")?).ok()?;
    let field = |at: usize| Some(i16::from_be_bytes([*header.rest.get(at)?, *header.rest.get(at + 1)?]));
    Some((header.flags, field(8)?, field(10)?))
}

fn is_subtitle(track: &&Track) -> bool {
    matches!(&track.handler, b"sbtl" | b"subt" | b"clcp")
}

/// The matrix that a track needs to be placed with the matrix `placed`, both without
/// their third columns. That of the movie applies to it as well, so this one has to
/// undo it.
fn own_matrix(movie: &Movie, placed: [f64; 6]) -> R<[f64; 6]> {
    let [a, b, _, c, d, _, x, y, _] = movie.matrix().unwrap_or([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]);
    let determinant = a * d - b * c;
    let [p, q, r, s] = [d, -b, -c, a].map(|value| value / determinant);
    let [e, f, g, h, left, top] = placed;
    let undone = |across: f64, down: f64| [across * p + down * r, across * q + down * s];
    let ([a, b], [c, d], [x, y]) = (undone(e, f), undone(g, h), undone(left - x, top - y));
    let matrix = [a, b, c, d, x, y];
    match matrix.iter().all(|value| value.abs() < 32768.0) {
        true => Ok(matrix),
        false => Err(unsupported("unsupported_format", "the matrix of the movie leaves no place for a track")),
    }
}

fn subtitle_track(
    movie: &Movie,
    new: &NewTrack,
    id: u32,
    language: [u8; 3],
    area: Area,
    origin: u64,
    quicktime: bool,
) -> R<Vec<u8>> {
    // All subtitles are in one group, of which one track is shown.
    let states = |track: &Track| layer_and_group(movie, track).unwrap_or_default();
    let others: Vec<_> = movie.tracks.iter().filter(is_subtitle).map(states).collect();
    let group = others.iter().map(|other| other.2).find(|&group| group != 0);
    let unused = || (1..i16::MAX).find(|group| movie.tracks.iter().all(|track| states(track).2 != *group));
    let is_enabled = others.iter().all(|other| other.0 & 1 == 0);
    // A lower layer lies in front.
    let layer = movie.tracks.iter().filter(|track| track.kind == "video").map(|track| states(track).1).min();
    let placed = [layer.unwrap_or(0).saturating_sub(1), group.or_else(unused).unwrap_or(0), 0, 0].map(i16::to_be_bytes).concat();
    let matrix = matrix_fields(own_matrix(movie, [1.0, 0.0, 0.0, 1.0, area.x, area.y])?);
    let rest = [&[0; 8][..], &placed, &matrix, &fixed(area.width), &fixed(area.height)].concat();
    let middle = [id.to_be_bytes(), [0; 4]].concat();
    // Enabled, and part of the movie.
    let flags = if is_enabled { 3 } else { 2 };
    let tkhd = Header { flags, created: 0, modified: 0, middle: &middle, duration: 0, rest: &rest };

    // Five bits for each letter.
    let language = language.iter().fold(0u16, |all, letter| all << 5 | (letter & 0x1F) as u16);
    let rest = [language.to_be_bytes(), [0; 2]].concat();
    let mdhd = Header { flags: 0, created: 0, modified: 0, middle: &new.timescale.to_be_bytes(), duration: 0, rest: &rest };
    let handler = |kind: &[u8; 4], typ: &[u8; 4]| full(b"hdlr", &[&kind[..], typ, &[0; 13]].concat());
    let mut minf = Vec::new();
    if quicktime {
        // `gmin`: graphics mode, a color, the balance of sound, and a reserved
        // field.
        let gmin = full(b"gmin", &[0, 0x40, 0x80, 0, 0x80, 0, 0x80, 0, 0, 0, 0, 0])?;
        minf.extend([boxed(b"gmhd", &gmin)?, handler(b"dhlr", b"url ")?].concat());
    } else {
        minf.extend(full(b"nmhd", &[])?);
    }
    // The samples lie in the same file.
    let dref = full(b"dref", &[&1u32.to_be_bytes()[..], &boxed(b"url ", &[0, 0, 0, 1])?].concat())?;
    minf.extend([boxed(b"dinf", &dref)?, stbl(new, origin, quicktime)?].concat());
    let kind = if quicktime { b"mhlr" } else { &[0; 4] };
    let mdia = [boxed(b"mdhd", &mdhd.write())?, handler(kind, b"sbtl")?, boxed(b"minf", &minf)?].concat();
    boxed(b"trak", &[boxed(b"tkhd", &tkhd.write())?, edts(new)?, boxed(b"mdia", &mdia)?].concat())
}

/// Whether the header of a track says that players show it by default.
/// Whether the structures in the file are those of QuickTime.
pub fn is_for_quicktime(movie: &Movie) -> R<bool> {
    is_quicktime(movie)
}

pub fn is_enabled(movie: &Movie, track: usize) -> bool {
    layer_and_group(movie, &movie.tracks[track]).is_some_and(|fields| fields.0 & 1 == 1)
}

/// How much larger a matrix without another angle than a right one shows the width and
/// the height of a track.
pub fn scales([a, b, _, c, d, ..]: &[f64; 9]) -> (f64, f64) {
    (a.abs() + b.abs(), c.abs() + d.abs())
}

/// How a matrix turns a track. `None` if it does not turn it by right angles.
pub fn orientation_of([a, b, _, c, d, ..]: &[f64; 9]) -> Option<Orientation> {
    let is_turned = *a == 0.0 && *d == 0.0;
    let is_mirrored = if is_turned { (*b < 0.0, *c < 0.0) } else { (*a < 0.0, *d < 0.0) };
    (is_turned || *b == 0.0 && *c == 0.0).then_some(Orientation { is_turned, is_mirrored })
}

/// Where the movie shows the picture of the track `track`. `None` if it is smaller than
/// one unit, or if its header does not state a size.
pub fn picture_area(movie: &Movie, track: usize) -> Option<Area> {
    area_of(movie, track).filter(|area| area.width >= 1.0 && area.height >= 1.0)
}

/// The same for a picture of any size.
pub fn area_of(movie: &Movie, track: usize) -> Option<Area> {
    let ([a, b, _, c, d, _, x, y, _], width, height) = movie.display(track)?;
    let corners = [(0.0, 0.0), (width, 0.0), (0.0, height), (width, height)].map(|(p, q)| (a * p + c * q + x, b * p + d * q + y));
    let range = |of: fn(&(f64, f64)) -> f64| {
        let values = corners.iter().map(of);
        (values.clone().fold(f64::INFINITY, f64::min), values.fold(f64::NEG_INFINITY, f64::max))
    };
    let ((left, right), (top, bottom)) = (range(|corner| corner.0), range(|corner| corner.1));
    let area = Area { x: left, y: top, width: right - left, height: bottom - top };
    (area.width > 0.0 && area.height > 0.0).then_some(area)
}

/// Whether two areas are the same as far as the numbers of a header can state it.
pub fn is_same_area(a: Area, b: Area) -> bool {
    let near = |a: f64, b: f64| (a - b).abs() < 0.5;
    near(a.x, b.x) && near(a.y, b.y) && near(a.width, b.width) && near(a.height, b.height)
}

// ===================== H.264 =====================

/// The boxes of a sample entry of video.
fn boxes_of(movie: &Movie, track: usize, entry: usize) -> R<Vec<([u8; 4], &[u8])>> {
    let content = &movie.moov[movie.tracks[track].entries[entry].1.clone()];
    // The fields of the entry end there.
    let boxes = if content.len() > 86 { parse_boxes_full(content, 86, content.len())? } else { Vec::new() };
    Ok(boxes.iter().map(|b| (b.typ, &content[b.hdr_start..b.end])).collect())
}

/// Whether a sample entry of video states what its colours are.
pub fn states_colors(movie: &Movie, track: usize, entry: usize) -> R<bool> {
    Ok(boxes_of(movie, track, entry)?.iter().any(|b| &b.0 == b"colr"))
}

/// Whether a sample entry says that only a part of pictures of this size is to be
/// shown.
pub fn is_cut_off(movie: &Movie, track: usize, entry: usize, size: (u32, u32)) -> R<bool> {
    let boxes = boxes_of(movie, track, entry)?;
    let Some(b) = boxes.iter().find(|b| &b.0 == b"clap") else { return Ok(false) };
    // The width, the height and two distances, all as fractions.
    let field = |at: usize| u32_at(b.1, 8 + 4 * at).unwrap_or(0) as u64;
    Ok(field(0) != size.0 as u64 * field(1) || field(2) != size.1 as u64 * field(3) || field(4) != 0 || field(6) != 0)
}

/// A box of a sample entry, as it is for pictures that the encoder made with these colours.
/// Players that find a `colr` believe it and not the stream.
fn converted(content: &[u8], color: &ColorInfo) -> Vec<u8> {
    let mut content = content.to_vec();
    let front = if content.starts_with(&[0, 0, 0, 1]) { 16 } else { 8 };
    if content.get(4..8) == Some(b"colr") {
        if let Some([b'n', b'c', b'l', b'c' | b'x', _, _, _, _, zero, matrix, range @ ..]) = content.get_mut(front..) {
            (*zero, *matrix) = (0, color.matrix_coefficients.unwrap_or(2));
            if let Some(range) = range.first_mut() {
                *range = *range & 0x7F | (color.full_range as u8) << 7;
            }
        }
    }
    content
}

/// The sample entry `avc1` for pictures that replace those of the track `track`, and
/// the paths of the boxes of the old one that it does not have. `entries` are the
/// numbers of the old sample entries in use, which have to agree. `color` is what the new
/// pictures state, if it is not what the old ones did.
pub fn avc_entry(
    movie: &Movie,
    track: usize,
    entries: &[usize],
    config: &Config,
    size: (u32, u32),
    is_resized: bool,
    is_rearranged: bool,
    color: Option<&ColorInfo>,
) -> R<(Vec<u8>, Vec<String>)> {
    let (described, left_out) = described(movie, track, entries, is_resized, is_rearranged, |b| Some(color.map_or_else(|| b.to_vec(), |color| converted(b, color))))?;
    let sets = |sets: &[Vec<u8>]| -> R<Vec<u8>> {
        let with_length = |set: &Vec<u8>| Some([&u16::try_from(set.len()).ok()?.to_be_bytes(), &set[..]].concat());
        let all = sets.iter().map(with_length).collect::<Option<Vec<_>>>();
        all.map(|all| all.concat()).ok_or_else(|| unsupported("unsupported_format", "a parameter set is too long"))
    };
    // The profile, its constraints and the level stand in front of the first set.
    let front = config.sps.first().and_then(|set| set.get(1..4)).unwrap_or(&[0; 3]);
    let counts = (0xFC | (config.nal_length_size as u8 - 1), 0xE0 | config.sps.len() as u8, config.pps.len() as u8);
    // 4:2:0 with 8 bits, and no extension of a set. Main profile does not have these fields.
    let high: &[u8] = if front[0] == 100 { &[0xFC | 1, 0xF8, 0xF8, 0] } else { &[] };
    let avcc = [&[1][..], front, &[counts.0, counts.1], &sets(&config.sps)?, &[counts.2], &sets(&config.pps)?, high].concat();
    Ok((picture_entry(b"avc1", size, 24, &[boxed(b"avcC", &avcc)?, described].concat())?, left_out))
}

/// The same for another codec. `boxes` are those that belong to it, and `color` is what
/// the new pictures are. Nothing but the entry says so, and no more the `shape` of a pixel
/// that the old stream stated.
#[allow(clippy::too_many_arguments)]
pub fn other_entry(
    movie: &Movie,
    track: usize,
    entries: &[usize],
    (typ, depth, boxes): (&[u8; 4], u16, &[u8]),
    size: (u32, u32),
    is_resized: bool,
    is_rearranged: bool,
    (color, shape): (&ColorInfo, Option<(u16, u16)>),
    is_quicktime: bool,
) -> R<(Vec<u8>, Vec<String>)> {
    // A profile says what R, G and B look like, and goes on doing so.
    let is_colr = |b: &[u8]| b.get(4..8) == Some(b"colr") && !matches!(b.get(8..12), Some(b"prof" | b"rICC"));
    let (mut described, left_out) = described(movie, track, entries, is_resized, is_rearranged, |b| (!is_colr(b)).then(|| b.to_vec()))?;
    let numbers = [color.colour_primaries, color.transfer_characteristics, color.matrix_coefficients];
    // That samples are R, G and B is what their codec says.
    let says_more = color.matrix_coefficients != Some(0) && (color.matrix_coefficients.is_some() || color.full_range);
    if says_more || numbers[..2].iter().any(Option::is_some) {
        let numbers: Vec<u8> = numbers.iter().flat_map(|number| [0, number.unwrap_or(2)]).collect();
        // QuickTime has no field for the range, and its own name for the box without it.
        let colr = match is_quicktime && !color.full_range {
            true => [&b"nclc"[..], &numbers].concat(),
            false => [&b"nclx"[..], &numbers, &[(color.full_range as u8) << 7]].concat(),
        };
        described.extend(boxed(b"colr", &colr)?);
    }
    let is_stated = described.windows(4).any(|d| d == b"pasp");
    if let Some((across, down)) = shape.filter(|(across, down)| across != down && !is_resized && !is_stated) {
        described.extend(boxed(b"pasp", &[across as u32, down as u32].map(u32::to_be_bytes).concat())?);
    }
    Ok((picture_entry(typ, size, depth, &[boxes, &described].concat())?, left_out))
}

/// The boxes of the old sample entries that new pictures keep, and the paths of the others.
/// `change` gets each of them, and drops it with `None`.
fn described(
    movie: &Movie,
    track: usize,
    entries: &[usize],
    is_resized: bool,
    is_rearranged: bool,
    change: impl Fn(&[u8]) -> Option<Vec<u8>>,
) -> R<(Vec<u8>, Vec<String>)> {
    // What the samples mean, and how pictures of this size are shown.
    let is_kept = |typ: &[u8; 4]| match typ {
        b"colr" | b"mdcv" | b"clli" | b"amve" | b"gama" => true,
        // Which part of a picture is for which eye, and where it lies on a sphere.
        b"st3d" | b"sv3d" => !is_rearranged,
        b"pasp" | b"clap" => !is_resized,
        _ => false,
    };
    let mut described: Option<Vec<u8>> = None;
    let mut left_out = Vec::new();
    for &entry in entries {
        let boxes = boxes_of(movie, track, entry)?;
        let kept = boxes.iter().filter(|b| is_kept(&b.0)).filter_map(|b| change(b.1)).flatten().collect();
        if described.get_or_insert_with(|| Vec::clone(&kept)) != &kept {
            let message = "the meaning or the shape of the samples changes within the track";
            return Err(unsupported("unsupported_format", message));
        }
        // That pictures are not interlaced says nothing new.
        let is_progressive = |b: &([u8; 4], &[u8])| &b.0 == b"fiel" && b.1.ends_with(&[1, 0]);
        for (typ, _) in boxes.iter().filter(|b| !is_kept(&b.0) && ![b"avcC", b"hvcC", b"av1C", b"vpcC", b"esds", b"glbl"].contains(&&b.0) && !is_progressive(b)) {
            let old = movie.tracks[track].entries.get(entry).map_or(*b"avc1", |entry| entry.0);
            let [old, typ] = [&old, typ].map(|typ| String::from_utf8_lossy(typ));
            let path = format!("moov/trak[{track}]/mdia/minf/stbl/stsd/{old}/{typ}");
            if !left_out.contains(&path) {
                left_out.push(path);
            }
        }
    }
    Ok((described.unwrap_or_default(), left_out))
}

/// A sample entry for pictures that states `depth` bits for each pixel.
fn picture_entry(typ: &[u8; 4], size: (u32, u32), depth: u16, boxes: &[u8]) -> R<Vec<u8>> {
    let [width, height] = [size.0, size.1].map(|size| (size as u16).to_be_bytes());
    let mut entry = vec![0, 0, 0, 0, 0, 0, 0, 1];
    entry.extend([0; 16]);
    entry.extend([width, height].concat());
    // 72 samples per inch, which means nothing, and one picture in each sample.
    entry.extend([0, 72, 0, 0, 0, 72, 0, 0, 0, 0, 0, 0, 0, 1]);
    // No name of an encoder, and no table of colours.
    entry.extend([&[0; 32][..], &depth.to_be_bytes(), &[0xFF, 0xFF]].concat());
    entry.extend(boxes);
    boxed(typ, &entry)
}

// ===================== AAC =====================

/// What the sample entry of AAC states besides its AudioSpecificConfig: the
/// bytes of the buffer, and the greatest and the average number of bits per
/// second.
pub struct Rates {
    pub buffer: u32,
    pub greatest: u32,
    pub average: u32,
}

/// The sample entry `mp4a` for AAC with this AudioSpecificConfig, in the structure of
/// `quicktime` or in that of MP4.
pub fn aac_entry(config: &[u8], sample_rate: u32, channels: usize, rates: Rates, quicktime: bool) -> R<Vec<u8>> {
    let descriptor = |tag: u8, content: &[u8]| [&[tag, content.len() as u8], content].concat();
    let [greatest, average] = [rates.greatest, rates.average].map(u32::to_be_bytes);
    // MPEG-4 sound (0x40) in a stream of sound (5 in the upper six bits).
    let decoder = [&[0x40, 0x15], &rates.buffer.to_be_bytes()[1..], &greatest, &average, &descriptor(5, config)].concat();
    let stream = [&[0; 3][..], &descriptor(4, &decoder), &descriptor(6, &[2])].concat();
    let esds = full(b"esds", &descriptor(3, &stream))?;

    // The field has 16 bits in front of the point. A higher rate is stated by
    // the configuration only.
    let rate = u16::try_from(sample_rate).unwrap_or(0).to_be_bytes();
    let mut entry = vec![0, 0, 0, 0, 0, 0, 0, 1];
    entry.extend([0, quicktime as u8, 0, 0, 0, 0, 0, 0, 0, channels as u8, 0, 16]);
    entry.extend(if quicktime { [0xFF, 0xFE] } else { [0; 2] });
    entry.extend([0, 0, rate[0], rate[1], 0, 0]);
    if quicktime {
        // Samples per packet, and the bytes of a sample.
        entry.extend([1024u32, 0, 0, 2].map(u32::to_be_bytes).concat());
        let format = [boxed(b"frma", b"mp4a")?, boxed(b"mp4a", &[0; 4])?, esds, boxed(&[0; 4], &[])?].concat();
        entry.extend(boxed(b"wave", &format)?);
    } else {
        entry.extend(esds);
    }
    boxed(b"mp4a", &entry)
}

/// The sample groups that state for `count` frames of AAC that a decoder needs
/// one frame in front of them.
pub fn aac_roll(count: u32) -> R<Vec<u8>> {
    super::foreign::roll(count, 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_box_states_the_colours_of_the_encoder() {
        let color = |matrix: u8, full_range: bool| ColorInfo { matrix_coefficients: Some(matrix), full_range, ..ColorInfo::default() };
        let converted = |content: &[u8]| converted(content, &color(1, false));
        let colr = |size: u8, kind: &[u8; 4], rest: &[u8]| [&[0, 0, 0, size][..], b"colr", kind, rest].concat();
        // The primaries and the transfer stay.
        assert_eq!(converted(&colr(19, b"nclx", &[0, 9, 0, 16, 0, 0, 0x80])), colr(19, b"nclx", &[0, 9, 0, 16, 0, 1, 0]));
        assert_eq!(converted(&colr(18, b"nclc", &[0, 1, 0, 13, 0, 0])), colr(18, b"nclc", &[0, 1, 0, 13, 0, 1]));
        let long = |matrix: u8| [&[0, 0, 0, 1][..], b"colr", &[0, 0, 0, 0, 0, 0, 0, 26], b"nclc", &[0, 1, 0, 1, 0, matrix]].concat();
        assert_eq!(converted(&long(0)), long(1));
        assert_eq!(super::converted(&colr(19, b"nclx", &[0, 1, 0, 1, 0, 1, 0]), &color(6, true)), colr(19, b"nclx", &[0, 1, 0, 1, 0, 6, 0x80]));
        for same in [colr(18, b"prof", &[0; 6]), colr(12, b"nclx", &[]), vec![0, 0, 0, 8]] {
            assert_eq!(converted(&same), same);
        }
    }
}
