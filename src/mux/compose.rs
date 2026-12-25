//! A movie that consists of the bytes of another one and of new tracks. No
//! file contains it: it exists only to be read by the writer, which copies
//! tracks and does nothing else. The rules are those of the convert
//! specification, §6.

use super::boxes::{boxed, contents, is_quicktime, Header};
use crate::input::{Input, Source};
use crate::movie::{find, name, Movie, Samples, Track};
use crate::{gapless, unsupported, BoxFull, R};

/// A track whose samples are new. The writer states how long it is.
pub struct NewTrack {
    pub place: Place,
    /// The only sample entry.
    pub entry: Vec<u8>,
    pub timescale: u32,
    /// All of them can be decoded alone, and are shown in this order. Their
    /// positions count from the start of the new data.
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
/// their samples.
pub fn compose(movie: &Movie, data: Input, tracks: &[NewTrack]) -> R<Composed> {
    let end = movie.boxes.last().map_or(0, |b| b.end);
    // The size of `mdat` has 64 bits.
    let origin = end + 16;
    let quicktime = is_quicktime(movie)?;
    let (mut d, mut left_out) = (movie.moov.clone(), Vec::new());
    let place = |index| tracks.iter().find(|new| matches!(new.place, Place::Of(place) if place == index));
    if (0..movie.tracks.len()).any(|index| place(index).is_some()) {
        for (at, path) in outdated(movie, |index| place(index).is_some()) {
            // Boxes of this type mean nothing, and the writer leaves them out.
            d[at + 4..at + 8].copy_from_slice(b"free");
            left_out.push(path);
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
                match place(number) {
                    Some(new) => content.extend(replaced(&d, &movie.tracks[number], new, origin)?),
                    None => content.extend(&d[child.hdr_start..child.end]),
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
    for b in movie.boxes.iter().filter(|b| &b.typ == b"moov") {
        pieces.extend([movie.input().part(at..b.start + 4), b"free".to_vec().into()]);
        at = b.start + 8;
    }
    pieces.extend([movie.input().part(at..end), header.into(), data, boxed(b"moov", &content)?.into()]);
    Ok(Composed { movie: Movie::read_input(Input::joined(pieces))?, left_out })
}

/// What states something about the sound of a track that is replaced: the
/// positions and paths of the boxes.
fn outdated(movie: &Movie, is_replaced: impl Fn(usize) -> bool) -> Vec<(usize, String)> {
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

fn full(typ: &[u8; 4], content: &[u8]) -> R<Vec<u8>> {
    boxed(typ, &[&[0; 4], content].concat())
}

/// `edts` for the edit list of a new track. Nothing if it needs none.
fn edts(new: &NewTrack) -> R<Vec<u8>> {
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
fn stbl(new: &NewTrack, origin: u64) -> R<Vec<u8>> {
    let samples = &new.samples;
    let words = |values: &[u32]| values.iter().flat_map(|value| value.to_be_bytes()).collect::<Vec<u8>>();
    let durations = samples.durations().runs();
    let rows: Vec<u32> = durations.iter().flat_map(|&(count, duration)| [count, duration]).collect();
    let chunks = samples.chunks();
    let ends = chunks.iter().skip(1).map(|chunk| chunk.first).chain([samples.count()]);
    let counts = chunks.iter().zip(ends).enumerate();
    let runs: Vec<u32> = counts.flat_map(|(i, (chunk, end))| [i as u32 + 1, (end - chunk.first) as u32, 1]).collect();
    let positions: Vec<u8> = chunks.iter().flat_map(|chunk| (origin + chunk.offset).to_be_bytes()).collect();
    let sizes: Vec<u32> = samples.sizes().from(0).collect();
    let content = [
        full(b"stsd", &[&words(&[1]), &new.entry[..]].concat())?,
        full(b"stts", &[words(&[durations.len() as u32]), words(&rows)].concat())?,
        full(b"stsc", &[words(&[chunks.len() as u32]), words(&runs)].concat())?,
        full(b"stsz", &[words(&[0, sizes.len() as u32]), words(&sizes)].concat())?,
        full(b"co64", &[words(&[chunks.len() as u32]), positions].concat())?,
        new.groups.clone(),
    ];
    boxed(b"stbl", &content.concat())
}

/// The box `trak` of the track `track`, whose movie has the `moov` box `d`,
/// with the samples of `new`.
fn replaced(d: &[u8], track: &Track, new: &NewTrack, origin: u64) -> R<Vec<u8>> {
    let copy = |b: &BoxFull| d[b.hdr_start..b.end].to_vec();
    let mut minf = Vec::new();
    for b in &track.minf {
        minf.extend(if &b.typ == b"stbl" { stbl(new, origin)? } else { copy(b) });
    }
    let mut mdia = Vec::new();
    for b in &track.mdia {
        mdia.extend(match &b.typ {
            b"mdhd" => boxed(b"mdhd", &Header { middle: &new.timescale.to_be_bytes(), ..Header::read(d, b)? }.write())?,
            b"minf" => boxed(b"minf", &minf)?,
            _ => copy(b),
        });
    }
    let mut trak = Vec::new();
    for b in &track.trak {
        match &b.typ {
            b"tkhd" => trak.extend([copy(b), edts(new)?].concat()),
            b"edts" => {}
            b"mdia" => trak.extend(boxed(b"mdia", &mdia)?),
            _ => trak.extend(copy(b)),
        }
    }
    boxed(b"trak", &trak)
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

/// The matrix of a track that lies in the area, without its third column. That of
/// the movie applies to it as well, so this one has to undo it.
fn placement(movie: &Movie, area: Area) -> R<[f64; 6]> {
    let [a, b, _, c, d, _, x, y, _] = movie.matrix().unwrap_or([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]);
    let determinant = a * d - b * c;
    let [p, q, r, s] = [d, -b, -c, a].map(|value| value / determinant);
    let (left, top) = (area.x - x, area.y - y);
    let matrix = [p, q, r, s, left * p + top * r, left * q + top * s];
    match matrix.iter().all(|value| value.abs() < 32768.0) {
        true => Ok(matrix),
        false => Err(unsupported("unsupported_format", "the matrix of the movie leaves no place for subtitles")),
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
    let fixed = |value: f64| ((value * 65536.0).round() as i32).to_be_bytes();
    let [a, b, c, d, x, y] = placement(movie, area)?.map(fixed);
    let matrix = [a, b, [0; 4], c, d, [0; 4], x, y, (1i32 << 30).to_be_bytes()];
    let rest = [&[0; 8][..], &placed, &matrix.concat(), &fixed(area.width), &fixed(area.height)].concat();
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
    minf.extend([boxed(b"dinf", &dref)?, stbl(new, origin)?].concat());
    let kind = if quicktime { b"mhlr" } else { &[0; 4] };
    let mdia = [boxed(b"mdhd", &mdhd.write())?, handler(kind, b"sbtl")?, boxed(b"minf", &minf)?].concat();
    boxed(b"trak", &[boxed(b"tkhd", &tkhd.write())?, edts(new)?, boxed(b"mdia", &mdia)?].concat())
}

/// Whether the header of a track says that players show it by default.
pub fn is_enabled(movie: &Movie, track: usize) -> bool {
    layer_and_group(movie, &movie.tracks[track]).is_some_and(|fields| fields.0 & 1 == 1)
}

/// Where the movie shows the picture of the track `track`. `None` if its header
/// does not state a size.
pub fn picture_area(movie: &Movie, track: usize) -> Option<Area> {
    let ([a, b, _, c, d, _, x, y, _], width, height) = movie.display(track)?;
    let corners = [(0.0, 0.0), (width, 0.0), (0.0, height), (width, height)].map(|(p, q)| (a * p + c * q + x, b * p + d * q + y));
    let range = |of: fn(&(f64, f64)) -> f64| {
        let values = corners.iter().map(of);
        (values.clone().fold(f64::INFINITY, f64::min), values.fold(f64::NEG_INFINITY, f64::max))
    };
    let ((left, right), (top, bottom)) = (range(|corner| corner.0), range(|corner| corner.1));
    let area = Area { x: left, y: top, width: right - left, height: bottom - top };
    (area.width >= 1.0 && area.height >= 1.0).then_some(area)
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

/// The sample entry `mp4a` for AAC with this AudioSpecificConfig.
pub fn aac_entry(movie: &Movie, config: &[u8], sample_rate: u32, channels: usize, rates: Rates) -> R<Vec<u8>> {
    let descriptor = |tag: u8, content: &[u8]| [&[tag, content.len() as u8], content].concat();
    let [greatest, average] = [rates.greatest, rates.average].map(u32::to_be_bytes);
    // MPEG-4 sound (0x40) in a stream of sound (5 in the upper six bits).
    let decoder = [&[0x40, 0x15], &rates.buffer.to_be_bytes()[1..], &greatest, &average, &descriptor(5, config)].concat();
    let stream = [&[0; 3][..], &descriptor(4, &decoder), &descriptor(6, &[2])].concat();
    let esds = full(b"esds", &descriptor(3, &stream))?;

    let quicktime = is_quicktime(movie)?;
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
    let description = [&[1, 0, 0, 0][..], b"roll", &[0, 0, 0, 2, 0, 0, 0, 1], &(-1i16).to_be_bytes()].concat();
    let assignment = [&b"roll"[..], &[0, 0, 0, 1], &count.to_be_bytes(), &[0, 0, 0, 1]].concat();
    Ok([boxed(b"sgpd", &description)?, full(b"sbgp", &assignment)?].concat())
}
