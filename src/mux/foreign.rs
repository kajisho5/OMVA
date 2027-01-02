//! A file of another format as a movie. The samples stay where they are: in
//! front of them goes the header of a `mdat` box, behind them a `moov` box that
//! describes them. No file contains this movie. It exists only to be read like
//! any other one (movie model specification, §3.6).

use super::boxes::{boxed, common, Header};
use super::compose::{edts, fixed, full, matrix_fields, stbl, NewTrack, Place};
use crate::chapters::{self, Mark};
use crate::input::{Input, Source};
use crate::movie::{Sample, Samples};
use crate::{unsupported, PErr, R};

/// What the movie model does not say about a file of another format.
#[derive(Debug, Clone, PartialEq)]
pub struct Foreign {
    /// The name of the format.
    pub format: &'static str,
    /// The length of the file, and how many of its bytes are of no use.
    pub size: u64,
    pub unrecognized: u64,
    /// What the file contains and the movie does not.
    pub left_out: Vec<String>,
}

impl Foreign {
    /// What a program loses that reads the movie instead of the file.
    pub fn lost(&self) -> Vec<String> {
        let behind = (self.unrecognized > 0).then(|| format!("{} bytes at the end of the file", self.unrecognized));
        self.left_out.iter().cloned().chain(behind).collect()
    }
}

/// A part of the media that is played from `start` on. All times are in units of
/// the media timescale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Played {
    pub start: i64,
    pub media: i64,
    pub length: i64,
}

pub struct ForeignTrack {
    /// `vide`, `soun`, `sbtl` or `data`.
    pub handler: [u8; 4],
    pub entry: Vec<u8>,
    pub timescale: u32,
    /// Their positions count from the start of the data.
    pub samples: Samples,
    /// In the order in which they are played. None overlaps another one.
    pub played: Vec<Played>,
    /// The size of the picture as it is shown, before the matrix applies.
    pub size: (f64, f64),
    pub matrix: [f64; 6],
    pub language: [u8; 3],
    /// A tag of BCP 47.
    pub language_tag: Option<String>,
    pub name: String,
    /// Whether players show the track by default.
    pub is_enabled: bool,
    /// Further boxes in `stbl`.
    pub groups: Vec<u8>,
}

pub fn too_long() -> PErr {
    unsupported("unsupported_format", "a frame lasts too long for a movie")
}

/// Let the movie begin with the first thing that is played. Its times are those of a clock
/// with `scale` ticks in a second, which was not 0 then.
pub fn begin_at_zero(tracks: &mut [ForeignTrack], scale: u32) {
    let scale = scale as i128;
    let start = |track: &ForeignTrack| track.played.first().map(|played| (played.start as i128 * scale).div_euclid(track.timescale as i128));
    let begins = tracks.iter().filter_map(start).min().unwrap_or(0);
    for track in tracks {
        let moved = (begins * track.timescale as i128 + scale / 2).div_euclid(scale) as i64;
        track.played.iter_mut().for_each(|played| played.start -= moved);
        // Less than a tick, by rounding.
        if let Some(first) = track.played.first_mut().filter(|first| first.start < 0) {
            let front = -first.start;
            *first = Played { start: 0, media: first.media + front, length: (first.length - front).max(1) };
        }
    }
}

/// The samples of frames that are each shown until the next one, and by how much all of
/// them are shown later than `times` says. The frames are in the order in which they are
/// decoded, and `order` has their numbers in that of their times. `place` tells where a
/// frame lies, how long it is, and whether a decoder can begin with it. `length` is for
/// how long the last one is shown.
pub fn in_order(place: impl Fn(usize) -> (u64, u32, bool), times: &[i64], order: &[usize], length: i64) -> R<(Samples, i64)> {
    let begins = |number: usize| times[order[number]];
    // A frame is decoded when as many frames have been shown as were decoded.
    let delay = (0..times.len()).map(|number| begins(number) - times[number]).max().unwrap_or(0);
    let mut samples = Samples::default();
    for (number, &shown) in times.iter().enumerate() {
        let time = begins(number);
        let duration = if number + 1 < times.len() { begins(number + 1) - time } else { length };
        let (offset, size, sync) = place(number);
        let sample = Sample {
            offset,
            size,
            time: time - begins(0),
            duration: u32::try_from(duration).map_err(|_| too_long())?,
            shift: i32::try_from(shown - time + delay).map_err(|_| too_long())?,
            sync,
            depends: 0,
            entry: 0,
        };
        samples.push(1, &sample);
    }
    Ok((samples, delay))
}

#[derive(Default)]
pub struct Facts {
    /// When the file was made, in seconds since 1904.
    pub created: u64,
    pub title: Option<String>,
    /// In units of [`chapters::TIMESCALE`].
    pub chapters: Vec<(u64, String)>,
}

/// Units of `from` in units of `to`, rounded.
fn rescaled(units: i64, from: u32, to: u32) -> i64 {
    ((2 * units as i128 * to as i128 + from as i128).div_euclid(2 * from as i128)) as i64
}

/// The edit list of a track, and when it ends, both in units of the movie
/// timescale.
fn edit_list(track: &ForeignTrack, timescale: u32) -> (Vec<(u64, i64)>, u64) {
    let units = |time: i64| rescaled(time, track.timescale, timescale);
    let (mut edits, mut at) = (Vec::new(), 0);
    for played in &track.played {
        let (start, end) = (units(played.start), units(played.start + played.length));
        if start > at {
            edits.push(((start - at) as u64, -1));
        }
        if end > start.max(at) {
            edits.push(((end - start.max(at)) as u64, played.media));
        }
        at = at.max(end);
    }
    if edits.is_empty() && track.samples.count() > 0 {
        // Without a list, all of it would be played.
        return (vec![(1, -1)], 1);
    }
    let whole = Played { start: 0, media: 0, length: track.samples.length() };
    // Sound that needs samples in front of it keeps the list, which states that
    // it begins at 0. Apple's software would assume something else without it.
    if track.played == [whole] && track.groups.is_empty() && track.samples.shifts().runs().iter().all(|run| run.1 == 0) {
        edits.clear();
    }
    (edits, at as u64)
}

fn trak(id: u32, track: ForeignTrack, timescale: u32, origin: u64) -> R<(Vec<u8>, u64)> {
    let (edits, end) = edit_list(&track, timescale);
    let is_sound = &track.handler == b"soun";
    // Of the tracks for the ears and of those with texts, players choose one.
    let group: i16 = match &track.handler {
        b"soun" => 1,
        b"sbtl" => 2,
        _ => 0,
    };
    let front = [0, group, if is_sound { 0x100 } else { 0 }, 0].map(i16::to_be_bytes).concat();
    let size = [fixed(track.size.0), fixed(track.size.1)].concat();
    let rest = [&[0; 8][..], &front, &matrix_fields(track.matrix), &size].concat();
    let middle = [id.to_be_bytes(), [0; 4]].concat();
    let flags = if track.is_enabled { 3 } else { 2 };
    let tkhd = Header { flags, created: 0, modified: 0, middle: &middle, duration: end, rest: &rest };

    let language = track.language.iter().fold(0u16, |all, letter| all << 5 | (letter & 0x1F) as u16);
    let rest = [language.to_be_bytes(), [0; 2]].concat();
    let length = track.samples.length().max(0) as u64;
    let mdhd = Header { flags: 0, created: 0, modified: 0, middle: &track.timescale.to_be_bytes(), duration: length, rest: &rest };
    let hdlr = full(b"hdlr", &[&[0; 4], &track.handler[..], &[0; 12], track.name.as_bytes(), &[0]].concat())?;
    let tag = track.language_tag.as_ref().map(|tag| full(b"elng", &[tag.as_bytes(), &[0]].concat())).transpose()?;
    let media = match &track.handler {
        b"vide" => boxed(b"vmhd", &[0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0])?,
        b"soun" => full(b"smhd", &[0; 4])?,
        _ => full(b"nmhd", &[])?,
    };
    let dref = full(b"dref", &[&1u32.to_be_bytes()[..], &boxed(b"url ", &[0, 0, 0, 1])?].concat())?;
    let ForeignTrack { entry, timescale, samples, groups, .. } = track;
    let new = NewTrack { place: Place::Of(0), entry, timescale, samples, edits, groups };
    let minf = [media, boxed(b"dinf", &dref)?, stbl(&new, origin, false)?].concat();
    let mdia = [boxed(b"mdhd", &mdhd.write())?, tag.unwrap_or_default(), hdlr, boxed(b"minf", &minf)?].concat();
    Ok((boxed(b"trak", &[boxed(b"tkhd", &tkhd.write())?, edts(&new)?, boxed(b"mdia", &mdia)?].concat())?, end))
}

/// `udta` with the chapters and the title. Nothing if there is neither.
/// `None` if the chapters do not fit.
fn udta(facts: &Facts) -> R<Option<Vec<u8>>> {
    let mut content = Vec::new();
    if !facts.chapters.is_empty() {
        let marks: Vec<Mark> = facts.chapters.iter().map(|(start, title)| Mark { start: *start, title: title.as_bytes() }).collect();
        let Some(marks) = chapters::written(&marks) else { return Ok(None) };
        content.extend(boxed(b"chpl", &marks)?);
    }
    if let Some(title) = &facts.title {
        let data = boxed(b"data", &[&[0, 0, 0, 1, 0, 0, 0, 0], title.as_bytes()].concat())?;
        let ilst = boxed(b"ilst", &boxed(b"\xA9nam", &data)?)?;
        let hdlr = full(b"hdlr", &[&[0; 4][..], b"mdirappl", &[0; 9]].concat())?;
        content.extend(full(b"meta", &[hdlr, ilst].concat())?);
    }
    match content.is_empty() {
        true => Ok(Some(content)),
        false => boxed(b"udta", &content).map(Some),
    }
}

/// The movie whose samples lie in `data`. The second value is false if the
/// chapters are not in it because there is no place for them.
pub fn movie(data: Input, tracks: Vec<ForeignTrack>, mut facts: Facts) -> R<(Input, bool)> {
    // The entries for packets of sound exist in QuickTime files only.
    let mut sound = tracks.iter().filter(|track| &track.handler == b"soun").peekable();
    let is_quicktime = sound.peek().is_some() && sound.all(|track| track.entry.get(28..30) == Some(&[0xFF, 0xFE]));
    let ftyp = boxed(b"ftyp", if is_quicktime { b"qt  \0\0\x02\0qt  " } else { b"isom\0\0\x02\0isomiso2mp41" })?;
    let header = [&1u32.to_be_bytes()[..], b"mdat", &(data.length() + 16).to_be_bytes()].concat();
    let origin = (ftyp.len() + header.len()) as u64;

    let timescale = common(tracks.iter().map(|track| track.timescale)).unwrap_or(90_000);
    let next = tracks.len() as u32 + 1;
    let (mut traks, mut end) = (Vec::new(), 0);
    for (id, track) in (1..).zip(tracks) {
        let (content, until) = trak(id, track, timescale, origin)?;
        traks.extend(content);
        end = end.max(until);
    }
    let rest = [
        &[0, 1, 0, 0, 1, 0][..],
        &[0; 10],
        &matrix_fields([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]),
        &[0; 24],
        &next.to_be_bytes(),
    ];
    let created = facts.created;
    let mvhd = Header { flags: 0, created, modified: created, middle: &timescale.to_be_bytes(), duration: end, rest: &rest.concat() };
    let (about, has_chapters) = match udta(&facts)? {
        Some(about) => (about, true),
        None => {
            facts.chapters.clear();
            (udta(&facts)?.unwrap_or_default(), false)
        }
    };
    let moov = boxed(b"moov", &[boxed(b"mvhd", &mvhd.write())?, traks, about].concat())?;
    Ok((Input::joined([[ftyp, header].concat().into(), data, moov.into()]), has_chapters))
}

/// Sample groups which state for `count` samples that a decoder needs `distance`
/// samples in front of them.
pub fn roll(count: u32, distance: u16) -> R<Vec<u8>> {
    let description = [&[1, 0, 0, 0][..], b"roll", &[0, 0, 0, 2, 0, 0, 0, 1], &(-(distance as i16)).to_be_bytes()].concat();
    let assignment = [&b"roll"[..], &[0, 0, 0, 1], &count.to_be_bytes(), &[0, 0, 0, 1]].concat();
    Ok([boxed(b"sgpd", &description)?, full(b"sbgp", &assignment)?].concat())
}
