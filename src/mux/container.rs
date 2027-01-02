//! Output in the formats without edit lists: AVI, FLV, Ogg, MPEG program and transport
//! streams, MXF, the files of uncompressed sound, and single streams without a container.
//! Specification: docs/containers-spec.md.
//!
//! `crate::writers` puts the bytes together. What is here decides what these formats can
//! say about a movie, and reads the written file again.

use super::matroska::{chapter_tracks, language, leave_out, track_name};
use super::verify::{passed, readable, Check};
use super::{compose, read_samples, Stream, Written};
use crate::digest::Digest;
use crate::elementary::{self, Format as Bare};
use crate::input::{Input, Source};
use crate::movie::{Clock, Movie, Track};
use crate::output::{write_failed, Temporary};
use crate::parallel::{processors, Helpers};
use crate::pcm_files::{Audio, Container, Kind};
use crate::reshape::Orientation;
use crate::video::Config;
use crate::{av1, mxf, picture, unsupported, writers, PErr, R};
use std::io::{BufWriter, Write};

/// The format that the name of a file asks for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Format {
    Avi,
    Flv,
    Ogg,
    Program,
    Transport,
    Mxf,
    Sound(Container),
    /// One stream without a container.
    Bare(Bare),
    /// The same with a header for each picture, whose codec is that of the track.
    Ivf,
}

const SECOND: u32 = 1_000_000_000;

impl Format {
    pub fn of(path: &str) -> Option<Format> {
        let name = path.rsplit(['/', '\\']).next().unwrap_or_default();
        Some(match name.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
            "avi" => Format::Avi,
            "flv" => Format::Flv,
            "ogg" | "oga" | "opus" => Format::Ogg,
            "mpg" | "mpeg" => Format::Program,
            "ts" | "m2t" => Format::Transport,
            "mxf" => Format::Mxf,
            "aif" | "aiff" => Format::Sound(Container::Aiff),
            "aifc" => Format::Sound(Container::Aifc),
            "caf" => Format::Sound(Container::Caf),
            "au" => Format::Sound(Container::Au),
            "rf64" => Format::Sound(Container::Rf64),
            "bw64" => Format::Sound(Container::Bw64),
            "h264" | "264" | "avc" => Format::Bare(Bare::Avc),
            "h265" | "265" | "hevc" => Format::Bare(Bare::Hevc),
            "m1v" => Format::Bare(Bare::Mpeg1),
            "m2v" => Format::Bare(Bare::Mpeg2),
            "obu" => Format::Bare(Bare::Av1),
            "ac3" => Format::Bare(Bare::Ac3),
            "eac3" | "ec3" => Format::Bare(Bare::Eac3),
            "aac" | "adts" => Format::Bare(Bare::Adts),
            "mp3" => Format::Bare(Bare::Mp3),
            "ivf" => Format::Ivf,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Format::Avi => "AVI",
            Format::Flv => "FLV",
            Format::Ogg => "Ogg",
            Format::Program => "MPEG program stream",
            Format::Transport => "MPEG transport stream",
            Format::Mxf => "MXF",
            Format::Sound(Container::Aiff) => "AIFF",
            Format::Sound(Container::Aifc) => "AIFF-C",
            Format::Sound(Container::Caf) => "CAF",
            Format::Sound(Container::Au) => "AU",
            Format::Sound(Container::Rf64) => "RF64",
            Format::Sound(Container::Bw64) => "BW64",
            Format::Sound(Container::Wave64) => "Wave64",
            Format::Bare(Bare::Adts) => "AAC with ADTS headers",
            Format::Bare(Bare::Ac3 | Bare::Eac3 | Bare::Mp3) => "a file of bare sound",
            Format::Bare(_) => "a bare stream of pictures",
            Format::Ivf => "IVF",
        }
    }

    /// Whether files of this format contain this codec, as far as it is written and can be
    /// read again.
    fn has(self, codec: &str) -> bool {
        match self {
            Format::Avi => matches!(
                codec,
                "h264" | "mpeg4" | "mpeg1video" | "mpeg2video" | "mjpeg" | "vp8" | "vp9" | "av1" | "png" | "ffv1" | "hap" | "v210" | "v308" | "v408" | "v410" | "r210" | "r10k" | "rawvideo" | "aac" | "ac3" | "mp2" | "mp3"
                    | "pcm_u8" | "alaw" | "mulaw" | "adpcm_ms" | "adpcm_ima_wav" | "adpcm_yamaha"
            ) || codec.starts_with("pcm_") && codec != "pcm_s8",
            Format::Flv => matches!(codec, "h264" | "hevc" | "av1" | "vp9" | "aac" | "mp3" | "ac3" | "eac3" | "flac" | "opus" | "pcm_u8" | "pcm_s16le"),
            Format::Ogg => matches!(codec, "opus" | "flac" | "vorbis"),
            Format::Program => matches!(codec, "mpeg1video" | "mpeg2video" | "mp2" | "mp3" | "ac3"),
            Format::Transport => matches!(codec, "h264" | "hevc" | "mpeg1video" | "mpeg2video" | "aac" | "ac3" | "mp2" | "mp3"),
            Format::Mxf => matches!(codec, "h264" | "hevc" | "aac" | "ac3") || codec.starts_with("pcm_s") && codec != "pcm_s8",
            Format::Sound(Container::Caf) => codec.starts_with("pcm_") && codec != "pcm_u8",
            Format::Sound(_) => codec.starts_with("pcm_"),
            Format::Bare(bare) => codec == match bare {
                Bare::Mpeg1 => "mpeg1video",
                Bare::Mpeg2 => "mpeg2video",
                Bare::Av1 => "av1",
                Bare::Adts => "aac",
                _ => bare.name(),
            },
            Format::Ivf => matches!(codec, "av1" | "vp8" | "vp9"),
        }
    }

    /// Whether the numbers of PCM are in the file as the name of the codec says. What is
    /// copied can have its bytes in the other order.
    fn keeps_order(self, codec: &str) -> bool {
        let (is_pcm, is_big) = (codec.starts_with("pcm_") && codec.len() > 6, codec.ends_with("be"));
        !is_pcm || match self {
            Format::Sound(Container::Caf) => true,
            Format::Sound(Container::Aifc) => is_big || codec == "pcm_s16le",
            Format::Sound(Container::Aiff | Container::Au) => is_big,
            _ => !is_big,
        }
    }

    /// Whether the file can contain one track only.
    fn is_single(self) -> bool {
        matches!(self, Format::Bare(_) | Format::Ivf)
    }

    /// Whether it says nothing about the times of pictures but how many there are per
    /// second, and maybe not even that.
    fn has_no_times(self) -> bool {
        matches!(self, Format::Bare(Bare::Avc | Bare::Hevc | Bare::Mpeg1 | Bare::Mpeg2 | Bare::Av1))
    }

    /// How far a time can be from the one that was asked for, in nanoseconds.
    fn step(self) -> i64 {
        match self {
            Format::Flv => 1_000_000,
            Format::Program | Format::Transport => 11_112,
            // Times out of a file that counts milliseconds are even only by half of one.
            _ if self.has_no_times() => 500_000,
            _ => 1,
        }
    }

    fn write(self, movie: &Movie, temporary: &Temporary) -> R<()> {
        let mut out = BufWriter::with_capacity(1 << 20, &temporary.file);
        match self {
            Format::Avi => writers::avi::write(movie, &mut out),
            Format::Flv => writers::flv::write(movie, &mut out),
            Format::Ogg => writers::ogg::write(movie, &mut out),
            Format::Program => writers::mpeg_ps::write(movie, &mut out),
            Format::Transport => writers::ts::write(movie, &mut out),
            Format::Mxf => writers::mxf::write(movie, &mut out, mxf::Pattern::Op1a),
            Format::Sound(container) => writers::pcm::write(movie, &mut out, container),
            Format::Bare(bare) => elementary::write(movie, 0, bare, &mut out),
            Format::Ivf => elementary::write(movie, 0, match movie.tracks[0].codec.as_str() {
                "av1" => Bare::IvfAv1,
                "vp8" => Bare::IvfVp8,
                _ => Bare::IvfVp9,
            }, &mut out),
        }?;
        out.flush().map_err(write_failed)
    }
}

/// Refuse a codec that is to be written to a file with this name, if the format has no place
/// for it. `needs_quicktime` tells whether MP4 files have no name for it, and MOV files do.
pub fn check_codec(output: &str, codec: &str, needs_quicktime: bool) -> R<()> {
    let fits = |path: &str| match (super::Format::of(path), Format::of(path)) {
        (Some(format), _) => format.holds(codec),
        (None, Some(format)) => format.has(codec) && format.keeps_order(codec),
        (None, None) => !needs_quicktime || is_named_mov(path),
    };
    if fits(output) {
        return Ok(());
    }
    let name = output.rsplit(['/', '\\']).next().unwrap_or_default();
    let ending = name.rsplit_once('.').map_or("without an ending".to_string(), |(_, ending)| format!("ending with .{}", ending.to_ascii_lowercase()));
    let others: Vec<&str> = [".mp4", ".mov", ".mkv", ".webm", ".avi", ".flv", ".ogg", ".mpg", ".ts", ".mxf", ".aiff", ".aifc", ".caf", ".au", ".rf64"].into_iter().filter(|other| fits(other)).collect();
    let message = format!("{codec} cannot be written to a file with a name {ending}; the possible endings are {}", others.join(", "));
    Err(unsupported("unsupported_codec", &message))
}

/// Whether the name of a file is that of a QuickTime file.
pub fn is_named_mov(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, ending)| ending.eq_ignore_ascii_case("mov") || ending.eq_ignore_ascii_case("qt"))
}

fn refused(format: Format, track: &Track, code: &str, what: &str) -> PErr {
    unsupported(code, &format!("track {} {what} {}; an MP4, MOV or MKV file can", track.number, format.name()))
}

/// Refuse what the format has no place for, and take out the tracks that are neither
/// pictures nor sound.
fn prepare(movie: &mut Movie, format: Format, left_out: &mut Vec<String>) -> R<()> {
    let for_chapters = chapter_tracks(movie);
    let mut kept = Vec::new();
    for (index, track) in std::mem::take(&mut movie.tracks).into_iter().enumerate() {
        let is_text = track.kind == "subtitle" || matches!(&track.handler, b"text" | b"sbtl" | b"subt" | b"clcp");
        if for_chapters.contains(&index) || !is_text && !matches!(track.kind, "video" | "audio") {
            let name = format!("moov/trak[{}]", track.number);
            if !left_out.contains(&name) {
                left_out.push(name);
            }
            continue;
        }
        if is_text {
            let message = format!(
                "track {} has subtitles, which are not written to {}; `remux --without {}` leaves the track out, and an MP4, MOV or MKV file can contain it",
                track.number, format.name(), track.number
            );
            return Err(unsupported("unsupported_codec", &message));
        }
        if !format.has(&track.codec) {
            let message = format!("track {} has the codec {}, which is not written to {}", track.number, track.codec, format.name());
            return Err(unsupported("unsupported_codec", &message));
        }
        kept.push(track);
    }
    if kept.is_empty() {
        return Err(unsupported("unsupported_combination", "no track of the movie can be written to this format"));
    }
    if format.is_single() && kept.len() > 1 {
        let numbers: Vec<String> = kept.iter().map(|track| track.number.to_string()).collect();
        let message = format!(
            "the movie has the tracks {}, and {} can only contain one; `remux --without` leaves tracks out, and `extract` takes one of sound",
            numbers.join(", "), format.name()
        );
        return Err(unsupported("unsupported_combination", &message));
    }
    movie.tracks = kept;
    Ok(())
}

/// How many pictures per second the track has on average, as a fraction.
fn average_rate(movie: &Movie, index: usize) -> Option<(u32, u32)> {
    let track = &movie.tracks[index];
    let (mut above, mut below) = (track.samples.count() as u128 * u128::from(track.timescale), u128::try_from(track.samples.length()).ok()?);
    let divisor = crate::matroska::greatest_common(above, below);
    (above, below) = (above.checked_div(divisor)?, below.checked_div(divisor)?);
    while above > u128::from(u32::MAX) || below > u128::from(u32::MAX) {
        (above, below) = (above / 2, below / 2);
    }
    Some((above as u32, below as u32)).filter(|rate| rate.0 > 0 && rate.1 > 0)
}

/// Read the file that was written. What a stream does not state about its times is added
/// from the movie and named in `left_out`.
fn read_again(path: &str, movie: &Movie, format: Format, left_out: &mut Vec<String>) -> R<Movie> {
    if format == Format::Bare(Bare::Mp3) {
        return Movie::open_mpeg_audio(Input::open(path)?);
    }
    match (Movie::open(path), average_rate(movie, 0)) {
        (Err(e), Some(rate)) if e.code == "missing_frame_rate" && format.has_no_times() => {
            left_out.push(format!("moov/trak[{}]/mdia/minf/stbl/stts (the stream does not state its {:.3} pictures per second)", movie.tracks[0].number, f64::from(rate.0) / f64::from(rate.1)));
            Movie::open_with_rate(path, rate)
        }
        (output, _) => output,
    }
}

/// What is not played of the first and of the last samples of a track, in ticks, although
/// a reader of a file without an edit list plays it.
fn hidden(movie: &Movie, index: usize, format: Format, clock: Clock) -> R<[i128; 2]> {
    let track = &movie.tracks[index];
    if track.changes_speed() {
        return Err(refused(format, track, "unsupported_edit_list", "plays a part at another speed, which cannot be stated in"));
    }
    let line = movie.timeline(index, clock);
    line.check_repeats()?;
    let first = track.samples.time(0);
    let (mut from, mut to) = (i64::MAX, i64::MIN);
    if track.kind == "video" {
        let shown: usize = line.runs().map(|run| run.count).sum();
        if shown != track.samples.count() {
            let message = "has pictures that are not shown, because the movie begins or ends between two key frames. That cannot be stated in";
            return Err(refused(format, track, "unsupported_edit_list", message));
        }
        for sample in track.samples.iter() {
            from = from.min(sample.composition());
            to = to.max(sample.composition() + i64::from(sample.duration));
        }
    } else {
        (from, to) = (first, first + track.samples.length());
    }
    let pieces = "is put together from several pieces, and something between them is not to be played. That cannot be stated in";
    let offset = writers::offset(movie, index).map_err(|_| refused(format, track, "unsupported_edit_list", pieces))?;
    let ticks = |time: i64| clock.ticks(time + offset, track.timescale);
    let start = line.runs().next().map_or(0, |run| run.first.start);
    Ok([start - ticks(from), ticks(to) - line.end()])
}

/// The samples as they are compared. Streams of H.264, H.265 and AV1 without a container
/// have units in addition, which say again what the sample entry says or where a picture
/// begins, and do without those that only fill up.
struct Units {
    codec: &'static str,
    width: usize,
    sets: Vec<Vec<u8>>,
}

impl Units {
    fn of(movie: &Movie, index: usize) -> R<Option<Units>> {
        let track = &movie.tracks[index];
        let codec = match track.codec.as_str() {
            "h264" => "h264",
            "hevc" => "hevc",
            "av1" => {
                let Config::Av1(record) = picture::configuration(movie, track, 0)? else { return Ok(None) };
                let sets = Self::obus(&record)?.into_iter().map(|(_, unit)| unit).collect();
                return Ok(Some(Units { codec: "av1", width: 0, sets }));
            }
            _ => return Ok(None),
        };
        let (width, sets) = writers::parameter_sets(movie, index)?;
        Ok(Some(Units { codec, width, sets }))
    }

    /// The OBUs of AV1 with their types, each as its first bytes without the flag for the
    /// size, and its payload: the last one of a sample may do without its size.
    fn obus(mut data: &[u8]) -> R<Vec<(u8, Vec<u8>)>> {
        let mut units = Vec::new();
        while !data.is_empty() {
            let head = av1::Head::read(data, data.len())?;
            let (unit, rest) = data.split_at(head.payload + head.size);
            let mut bytes = vec![unit[0] & !2];
            bytes.extend_from_slice(&unit[1..1 + usize::from(unit[0] >> 2 & 1)]);
            bytes.extend_from_slice(&unit[head.payload..]);
            units.push((head.kind, bytes));
            data = rest;
        }
        Ok(units)
    }

    fn digest(&self, data: &[u8], sets: &[Vec<u8>], digest: &mut Digest) -> R<()> {
        let mut add = |unit: &[u8]| {
            if !sets.iter().any(|set| set == unit) {
                digest.update(&(unit.len() as u32).to_be_bytes());
                digest.update(unit);
            }
        };
        if self.codec == "av1" {
            Self::obus(data)?.iter().filter(|(kind, _)| *kind != 2).for_each(|(_, unit)| add(unit));
            return Ok(());
        }
        for unit in crate::h264::split_nals(data, self.width)? {
            let &first = unit.first().unwrap_or(&0);
            let is_idle = if self.codec == "hevc" { matches!(first >> 1 & 63, 35 | 38) } else { matches!(first & 31, 9 | 12) };
            if !is_idle {
                add(unit);
            }
        }
        Ok(())
    }
}

/// A digest of what the samples of a track contain. `sets` are the parameter sets that do
/// not count.
fn content(movie: &Movie, index: usize, sets: &[Vec<u8>]) -> R<String> {
    let track = &movie.tracks[index];
    let mut digest = Digest::new();
    if let Some(units) = Units::of(movie, index)? {
        for sample in track.samples.iter() {
            units.digest(&movie.input().bytes(sample.offset, sample.size as usize)?, sets, &mut digest)?;
        }
        return Ok(digest.finish());
    }
    let count = track.samples.count();
    let mut places = track.samples.places(0..count);
    if !track.codec.starts_with("pcm_") {
        read_samples(movie, &mut places, count, &mut digest, None, |_| Ok(()))?;
        return Ok(digest.finish());
    }
    let format = writers::pcm::format(track)?;
    let kind = if format.kind == Kind::Float { Kind::Float } else { Kind::Signed };
    read_samples(movie, &mut places, count, &mut Digest::new(), None, |data| {
        digest.update(&Audio { format, data }.convert(kind, true)?);
        Ok(())
    })?;
    Ok(digest.finish())
}

/// What a decoder is told about a track.
fn described(movie: &Movie, index: usize) -> R<String> {
    let track = &movie.tracks[index];
    let entry = track.samples.entries().from(0).next().unwrap_or(0) as usize;
    let stated = movie.describe(index, entry)?;
    Ok(match track.kind {
        "video" => format!("{} {:?} x {:?}", stated.codec, stated.width, stated.height),
        _ => {
            let codec = match writers::pcm::format(track) {
                Ok(format) => format!("{} {} bits", if format.kind == Kind::Float { "real" } else { "whole" }, format.bits),
                Err(_) => stated.codec,
            };
            format!("{codec} {:?} Hz, {:?} channels", stated.sample_rate, stated.channels)
        }
    })
}

fn check(name: String, expected: impl ToString, actual: impl ToString) -> Check {
    let (expected, actual) = (expected.to_string(), actual.to_string());
    Check { name, ok: expected == actual, expected, actual }
}

/// When each sample is played if all of them are, in ticks. Uncompressed sound counts as
/// a single one.
fn times(movie: &Movie, index: usize, clock: Clock) -> R<Vec<i128>> {
    let track = &movie.tracks[index];
    let offset = writers::offset(movie, index)?;
    let count = if track.codec.starts_with("pcm_") || matches!(&*track.codec, "alaw" | "mulaw") { 1 } else { usize::MAX };
    Ok(track.samples.iter().take(count).map(|sample| clock.ticks(sample.composition() + offset, track.timescale)).collect())
}

/// Write `movie` as a file of this format into `temporary`, and check it. `not_carried_over`
/// is what is missing in the movie already.
pub fn write(mut movie: Movie, format: Format, temporary: &Temporary, mut not_carried_over: Vec<String>) -> R<Written> {
    let left_out = &mut not_carried_over;
    prepare(&mut movie, format, left_out)?;
    let movie = &movie;
    let count = movie.tracks.len();
    let clock = Clock::new(movie.timescales().chain([SECOND]));
    let hides = (0..count).map(|index| hidden(movie, index, format, clock)).collect::<R<Vec<_>>>()?;
    format.write(movie, temporary)?;

    if leave_out(movie, 0..count, left_out).is_some() {
        left_out.push("moov/udta/meta/ilst/\u{a9}nam".to_string());
    }
    left_out.extend(super::matroska::other_boxes(movie));
    if super::boxes::marks(movie).is_none_or(|marks| !marks.is_empty()) {
        left_out.push("moov/udta/chpl (chapters)".to_string());
    }
    let output = readable(read_again(&temporary.path, movie, format, left_out))?;
    let both = Clock::new(movie.timescales().chain(output.timescales()).chain([SECOND]));
    let mut checks = vec![check("stream_count".to_string(), count, output.tracks.len())];
    let mut streams = Vec::new();
    let (mut by, mut first_length) = (None, None);
    // AVI and MPEG streams have their own order of tracks: pictures first.
    let mut free: Vec<usize> = (0..output.tracks.len()).collect();
    for (index, source) in movie.tracks.iter().enumerate() {
        let Some(number) = free.iter().position(|&number| output.tracks[number].kind == source.kind).map(|at| free.remove(at)) else {
            checks.push(check(format!("track{index}.codec_type"), source.kind, "none"));
            continue;
        };
        let track = &output.tracks[number];
        let name = |what: &str| format!("track{index}.{what}");
        checks.push(check(name("format"), described(movie, index)?, readable(described(&output, number))?));
        checks.push(check(name("samples"), source.samples.count(), track.samples.count()));
        let sets = Units::of(movie, index)?.map(|units| units.sets).unwrap_or_default();
        // Both are read at the same time, if there is a second processor.
        let helpers = Helpers::new(processors() - 1);
        let (before, after) = std::thread::scope(|scope| {
            let helper = helpers.start(scope, || content(movie, index, &sets));
            let after = content(&output, number, &sets);
            let before = helper.and_then(|helper| helper.join().ok()).unwrap_or_else(|| content(movie, index, &sets));
            (before, after)
        });
        checks.push(check(name("payload_digest"), before?, readable(after)?));
        if source.kind == "video" {
            let syncs = |track: &Track| track.samples.syncs().from(0).collect::<Vec<bool>>();
            let (a, b) = (syncs(source), syncs(track));
            let alike = a.iter().zip(&b).take_while(|(a, b)| a == b).count();
            checks.push(check(name("key_frames"), format!("{} samples alike", a.len()), format!("{alike} samples alike")));
        }

        let (a, b) = (times(movie, index, both)?, readable(times(&output, number, both))?);
        let (Some(first), Some(begins)) = (a.first(), b.first()) else { continue };
        // The file may count from another moment, but from the same one for all tracks.
        let by = *by.get_or_insert(begins - first);
        // Ogg counts the samples of Vorbis, whose times are rounded to milliseconds in MKV.
        let step = if source.codec == "vorbis" { 1_000_000 } else { format.step() };
        let near = both.ticks(step, SECOND) * 2 + both.ticks(1, track.timescale) + both.ticks(1, source.timescale);
        let late = begins - first - by;
        let length = both.ticks(i64::from(source.samples.durations().from(0).next().unwrap_or(0)), source.timescale);
        // AVI counts pictures and frames of sound, and cannot begin within one.
        let both_lengths = length + *first_length.get_or_insert(length);
        let allowed = if format == Format::Avi { near + both_lengths / 2 } else { near };
        let alike = a.iter().zip(&b).take_while(|(a, b)| (**b - **a - by - late).abs() <= near).count();
        if alike < a.len() && a.len() == b.len() && format.has_no_times() {
            let message = "does not show its pictures as evenly as its stream says. The times cannot be stated in";
            return Err(refused(format, source, "unsupported_combination", message));
        }
        let start = if late.abs() <= allowed { "right".to_string() } else { format!("{:+.6} s", both.seconds(late)) };
        checks.push(check(name("presentation"), format!("{} times alike, start right", a.len()), format!("{alike} times alike, start {start}")));
        if late.abs() > near {
            left_out.push(format!("moov/trak[{}]/edts (the track begins {:.3} s too {})", source.number, both.seconds(late.abs()), if late > 0 { "late" } else { "early" }));
        }

        // What the edit list hides, and this file does not.
        let after = output.timeline(number, both);
        let plays = both.seconds(after.end() - after.runs().next().map_or(0, |run| run.first.start));
        let line = movie.timeline(index, both);
        let wanted = both.seconds(line.end() - line.runs().next().map_or(0, |run| run.first.start));
        let [front, back] = hides[index].map(|ticks| clock.seconds(ticks));
        if source.kind == "audio" && plays - wanted > 0.0005 {
            left_out.push(format!(
                "moov/trak[{}]/edts ({front:.6} s in front of the sound and {back:.6} s behind it, which should not be heard)", source.number
            ));
        }
        for (what, before, after) in facts(movie, index)?.into_iter().zip(facts(&output, number)?).map(|(a, b)| (a.0, a.1, b.1)) {
            if before != after && !before.is_empty() {
                left_out.push(format!("moov/trak[{}]/{what} ({before})", source.number));
            }
        }
        streams.push(Stream { codec: track.codec.clone(), kind: track.kind, samples: source.samples.count(), duration: plays });
    }
    Ok(Written { size: output.file_size(), streams, checks: passed(checks)?, not_carried_over })
}

/// What a movie says about a track and not every format can: how it is to be shown, its
/// language and its name. Nothing counts as said if it is the usual.
fn facts(movie: &Movie, index: usize) -> R<Vec<(&'static str, String)>> {
    let track = &movie.tracks[index];
    let (code, tag) = language(movie, track);
    let mut facts = vec![
        ("mdia/mdhd language", tag.unwrap_or(code).replace("und", "")),
        ("mdia/hdlr name", track_name(movie, track)),
    ];
    if track.kind == "video" {
        let entry = track.samples.entries().from(0).next().unwrap_or(0) as usize;
        let pixel = movie.describe(index, entry)?.pixel.filter(|(x, y)| x != y);
        let matrix = movie.display(index).map(|(matrix, ..)| matrix);
        let turned = matrix.map(|matrix| match compose::orientation_of(&matrix) {
            Some(orientation) if orientation == Orientation::UPRIGHT => String::new(),
            Some(orientation) => format!("turned: {}, mirrored: {:?}", orientation.is_turned, orientation.is_mirrored),
            None => "turned by another angle".to_string(),
        });
        let has_colors = crate::sample_entry::entry_content(&movie.moov[track.entries[entry].1.clone()], track.stsd_version, false, b"colr").is_some();
        facts.push(("tkhd matrix", turned.unwrap_or_default()));
        facts.push(("tkhd flags", if compose::is_enabled(movie, index) { "" } else { "disabled" }.to_string()));
        facts.push(("mdia/minf/stbl/stsd/pasp", pixel.map_or(String::new(), |(x, y)| format!("{x}:{y}"))));
        facts.push(("mdia/minf/stbl/stsd/colr", if has_colors { "colours" } else { "" }.to_string()));
    }
    Ok(facts)
}
