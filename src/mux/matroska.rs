//! Writing a movie as Matroska or WebM (docs/matroska-spec.md, §8 to §10). The
//! movie was put together like any other output, but only in memory. What this
//! format cannot state about it is an error, or is named in the report.

use super::boxes::{marks, Header};
use super::compose::{is_enabled, orientation_of};
use super::verify::{lacks_layer, passed, readable, Check};
use super::{read_samples, Stream, Written, BLOCK};
use crate::chapters;
use crate::digest::Digest;
use crate::matroska::{frame_length, lacks_length, OTHER_CODES};
use crate::input::{Input, Source};
use crate::movie::{body, find, name, u32_at, Clock, Movie, Preroll, Shown, Timeline, Track};
use crate::output::{write_failed, Temporary};
use crate::reshape::Orientation;
use crate::sample_entry::{entry_content, foreign_codec, foreign_private, picture_esds, read_esds, windows_sound};
use crate::subtitles::{self, BOLD, ITALIC, UNDERLINED};
use crate::{corrupt, parse_boxes_full, unsupported, BoxFull, PErr, R};
use std::io::{BufWriter, Write};
use std::ops::Range;

const SECOND: u32 = 1_000_000_000;
/// A tick is a millisecond, as WebM recommends. All readers know this length.
const TICKS: u32 = 1000;
/// A cluster ends after so many ticks or bytes at the latest, and before a key frame
/// if it has lasted for a second.
const LONGEST: i64 = 5000;
const LARGEST: u64 = 5 << 20;
/// Longer texts are not read.
const LONGEST_TEXT: u64 = 1 << 20;
/// Seconds from the start of 1904 to that of 2001.
const EPOCH: i64 = 35_430 * 86_400;

/// The format that the name of a file asks for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Format {
    Matroska,
    WebM,
}

impl Format {
    pub fn of(path: &str) -> Option<Format> {
        let name = path.rsplit(['/', '\\']).next().unwrap_or_default();
        match name.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
            "mkv" | "mka" | "mks" | "mk3d" => Some(Format::Matroska),
            "webm" => Some(Format::WebM),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        if self == Format::WebM { "WebM" } else { "Matroska" }
    }

    /// Whether the codec with this name of ours can be written to files of this format.
    pub(super) fn holds(self, codec: &str) -> bool {
        match self {
            Format::WebM => matches!(codec, "vp8" | "vp9" | "av1" | "opus" | "vorbis"),
            _ => !matches!(codec, "adpcm_ima_qt" | "pcm_f32be" | "pcm_f64be"),
        }
    }

    /// Whether files of this format contain this codec.
    fn has(self, codec: &str) -> bool {
        self == Format::Matroska || matches!(codec, "V_VP8" | "V_VP9" | "V_AV1" | "A_VORBIS" | "A_OPUS" | "D_WEBVTT/SUBTITLES")
    }
}

// ===================== EBML =====================

/// The length `value` in `count` bytes.
fn length(value: u64, count: u32) -> Vec<u8> {
    (value | 1 << (7 * count)).to_be_bytes()[8 - count as usize..].to_vec()
}

/// The start of the element `id` with a content of `size` bytes.
fn head(id: u32, size: u64) -> Vec<u8> {
    // The value with all bits set means that the length is not known.
    let count = (1..8).find(|count| size < (1 << (7 * count)) - 1).unwrap_or(8);
    let id = id.to_be_bytes();
    [&id[id.iter().take_while(|byte| **byte == 0).count()..], &length(size, count)].concat()
}

fn element(id: u32, content: &[u8]) -> Vec<u8> {
    [&head(id, content.len() as u64), content].concat()
}

fn master(id: u32, content: impl IntoIterator<Item = Vec<u8>>) -> Vec<u8> {
    element(id, &content.into_iter().collect::<Vec<_>>().concat())
}

fn unsigned(id: u32, value: u64) -> Vec<u8> {
    element(id, &value.to_be_bytes()[(value.leading_zeros() / 8).min(7) as usize..])
}

fn signed(id: u32, value: i64) -> Vec<u8> {
    let same = if value < 0 { value.leading_ones() } else { value.leading_zeros() };
    element(id, &value.to_be_bytes()[((same.max(1) - 1) / 8) as usize..])
}

fn binary(id: u32, value: &[u8]) -> Vec<u8> {
    element(id, value)
}

fn float(id: u32, value: f64) -> Vec<u8> {
    element(id, &value.to_be_bytes())
}

// ===================== The codecs =====================

/// What a track is for a decoder.
#[derive(Debug, Clone, PartialEq)]
struct Coded {
    codec: String,
    private: Vec<u8>,
    /// The bits of a sample of sound, if they count.
    depth: Option<u32>,
    /// Bytes of MP4 in front of each frame.
    header: usize,
}

fn not_written(format: Format, track: &Track, reason: &str) -> PErr {
    let (codec, index) = (&track.codec, track.number);
    let message = format!("track {index} has the codec {codec}, which {reason} {} file; `remux --without {index}` leaves the track out", format.name());
    unsupported("unsupported_codec", &message)
}

/// What stands in front of the first picture of MPEG-2 (H.262, §6.2.2): QuickTime and MXF keep
/// the sequence header in the samples only.
fn sequence_header(movie: &Movie, track: &Track, entry: usize) -> R<Option<Vec<u8>>> {
    let Some(sample) = track.samples.iter().find(|sample| sample.entry as usize == entry) else { return Ok(None) };
    let data = movie.input().bytes(sample.offset, sample.size.min(1 << 12) as usize)?;
    let end = data.windows(4).position(|code| matches!(code, [0, 0, 1, 0 | 0xB8]));
    Ok(end.filter(|_| data.starts_with(&[0, 0, 1, 0xB3])).map(|end| data[..end].to_vec()))
}

/// Whether Matroska has no name of its own for these pictures, and each of them stands for
/// itself.
fn is_of_quicktime(typ: &[u8; 4], codec: &str) -> bool {
    typ != b"mkv " && matches!(codec, "hap" | "rawvideo" | "v210" | "v308" | "v408" | "v410" | "r210" | "r10k")
}

/// The codec of the samples that use the sample entry `entry`. `None` if this
/// component has no name for it.
fn coded(movie: &Movie, index: usize, entry: usize) -> R<Option<Coded>> {
    let track = &movie.tracks[index];
    let (typ, place) = &track.entries[entry];
    let (d, version, is_sound) = (&movie.moov[place.clone()], track.stsd_version, track.kind == "audio");
    let content = |name: &[u8; 4]| entry_content(d, version, is_sound, name);
    // Behind the version and the flags.
    let inner = |name: &[u8; 4]| content(name).and_then(|d| d.get(4..)).map(<[u8]>::to_vec);
    let plain = |codec: &str, private: Option<Vec<u8>>| private.map(|private| Coded { codec: codec.to_string(), private, depth: None, header: 0 });
    let config = || if is_sound { read_esds(d, version, 0, d.len()).asc } else { picture_esds(d).asc };
    if typ == b"mkv " {
        let codec = String::from_utf8_lossy(foreign_codec(d, version, track.kind)).into_owned();
        let Some(private) = foreign_private(d, version, track.kind) else { return Ok(None) };
        let (codec, depth) = match codec.strip_prefix("A_PCM/").and_then(|codec| codec.rsplit_once('/')) {
            Some((kind, depth)) => (format!("A_PCM/{kind}"), depth.parse().ok()),
            None => (codec, None),
        };
        return Ok(matches!(track.kind, "video" | "audio").then(|| Coded { codec, private: private.to_vec(), depth, header: 0 }));
    }
    if track.kind == "video" {
        return Ok(match typ {
            b"avc1" | b"avc3" => plain("V_MPEG4/ISO/AVC", content(b"avcC").map(<[u8]>::to_vec)),
            b"hvc1" | b"hev1" => plain("V_MPEGH/ISO/HEVC", content(b"hvcC").map(<[u8]>::to_vec)),
            b"av01" => plain("V_AV1", content(b"av1C").map(<[u8]>::to_vec)),
            b"vp08" => plain("V_VP8", Some(Vec::new())),
            b"vp09" => plain("V_VP9", inner(b"vpcC").and_then(|d| {
                let &[profile, level, kinds, ..] = &d[..] else { return None };
                let fields = [(1, profile), (2, level), (3, kinds >> 4), (4, kinds >> 1 & 7)];
                Some(fields.iter().filter(|field| *field != &(2, 0)).flat_map(|field| [field.0, 1, field.1]).collect())
            })),
            b"mp4v" => match picture_esds(d).object_type_indication {
                Some(0x20) => plain("V_MPEG4/ISO/ASP", Some(config())),
                Some(0x60..=0x65) => plain("V_MPEG2", Some(config())),
                Some(0x6A) => plain("V_MPEG1", Some(config())),
                Some(0x6C) => plain("V_MJPEG", Some(Vec::new())),
                Some(0x6D) => plain("V_MS/VFW/FOURCC", windows_header(d, b"MPNG")),
                _ => None,
            },
            b"png " => plain("V_MS/VFW/FOURCC", windows_header(d, b"MPNG")),
            b"jpeg" => plain("V_MJPEG", Some(Vec::new())),
            b"FFV1" => plain("V_FFV1", Some(content(b"glbl").unwrap_or_default().to_vec())),
            b"ap4x" | b"ap4h" | b"apch" | b"apcn" | b"apcs" | b"apco" => {
                plain("V_PRORES", Some(typ.to_vec())).map(|coded| Coded { header: 8, ..coded })
            }
            // The whole sample entry says what the samples are, as it does in QuickTime.
            _ if is_of_quicktime(typ, &movie.describe(index, entry)?.codec) => plain("V_QUICKTIME", Some(d.to_vec())),
            _ if movie.describe(index, entry)?.codec == "mpeg2video" => plain("V_MPEG2", sequence_header(movie, track, entry)?),
            _ => None,
        });
    }
    let stated = movie.describe(index, entry)?;
    Ok(match stated.codec.as_str() {
        "aac" => plain("A_AAC", Some(config()).filter(|config| !config.is_empty())),
        "mp1" => plain("A_MPEG/L1", Some(Vec::new())),
        "mp2" => plain("A_MPEG/L2", Some(Vec::new())),
        "mp3" => plain("A_MPEG/L3", Some(Vec::new())),
        "ac3" => plain("A_AC3", Some(Vec::new())),
        "eac3" => plain("A_EAC3", Some(Vec::new())),
        "dts" => plain("A_DTS", Some(Vec::new())),
        "adpcm_ms" | "adpcm_ima_wav" | "adpcm_ima_oki" | "adpcm_yamaha" => plain("A_MS/ACM", windows_sound(d, version, typ).map(<[u8]>::to_vec)),
        codec @ ("alaw" | "mulaw") => plain("A_MS/ACM", law_header(codec == "alaw", stated.sample_rate, stated.channels)),
        "vorbis" => plain("A_VORBIS", Some(config()).filter(|config| !config.is_empty())),
        "flac" => plain("A_FLAC", inner(b"dfLa").map(|blocks| [b"fLaC", &blocks[..]].concat())),
        "alac" => plain("A_ALAC", inner(b"alac").filter(|config| config.len() >= 24)),
        "opus" => plain("A_OPUS", content(b"dOps").and_then(|d| {
            // The numbers have their lowest byte in front here.
            let (&[_, channels, a, b, c, d, e, f, g, h, family], mapping) = d.split_first_chunk()?;
            Some([b"OpusHead\x01", &[channels, b, a, f, e, d, c, h, g, family][..], mapping].concat())
        })),
        codec => {
            let pcm = |name: &str, bits| plain(name, Some(Vec::new())).map(|coded| Coded { depth: Some(bits), ..coded });
            match codec {
                "pcm_u8" => pcm("A_PCM/INT/LIT", 8),
                "pcm_s16le" => pcm("A_PCM/INT/LIT", 16),
                "pcm_s24le" => pcm("A_PCM/INT/LIT", 24),
                "pcm_s32le" => pcm("A_PCM/INT/LIT", 32),
                "pcm_s16be" => pcm("A_PCM/INT/BIG", 16),
                "pcm_s24be" => pcm("A_PCM/INT/BIG", 24),
                "pcm_s32be" => pcm("A_PCM/INT/BIG", 32),
                "pcm_f32le" => pcm("A_PCM/FLOAT/IEEE", 32),
                "pcm_f64le" => pcm("A_PCM/FLOAT/IEEE", 64),
                _ => None,
            }
        }
    })
}

/// The WAVEFORMATEX of Windows for A-law or µ-law, for which Matroska has no name.
fn law_header(is_a: bool, rate: Option<u32>, channels: Option<u32>) -> Option<Vec<u8>> {
    let (rate, channels) = (rate?, u16::try_from(channels?).ok()?);
    let each_second = rate.checked_mul(channels.into())?;
    let tag: u16 = if is_a { 6 } else { 7 };
    Some([&tag.to_le_bytes()[..], &channels.to_le_bytes(), &rate.to_le_bytes(), &each_second.to_le_bytes(), &channels.to_le_bytes(), &[8, 0, 0, 0]].concat())
}

/// The BITMAPINFOHEADER of Windows, for a codec that Matroska has no name for. `d` is the
/// sample entry.
fn windows_header(d: &[u8], code: &[u8; 4]) -> Option<Vec<u8>> {
    let side = |at: usize| d.get(at..at + 2).map(|d| u32::from(u16::from_be_bytes([d[0], d[1]])));
    let (width, height) = (side(32)?, side(34)?);
    let sizes = [40, width, height].map(u32::to_le_bytes).concat();
    // One plane, and 24 bits for each pixel.
    let size = (width as u64 * height as u64 * 3).min(u32::MAX as u64) as u32;
    Some([&sizes[..], &[1, 0, 24, 0], code, &size.to_le_bytes(), &[0; 16]].concat())
}

/// The codec of a whole track, and the number of a sample entry in use.
fn codec_of(movie: &Movie, index: usize, format: Format) -> R<(Coded, usize)> {
    let track = &movie.tracks[index];
    let mut used: Vec<u32> = track.samples.entries().runs().iter().map(|run| run.1).collect();
    used.sort_unstable();
    used.dedup();
    let first = *used.first().unwrap_or(&0) as usize;
    let coded_as = |entry: usize| {
        let coded = coded(movie, index, entry)?.ok_or_else(|| not_written(format, track, "cannot be written to a"))?;
        if !format.has(&coded.codec) {
            return Err(not_written(format, track, "must not be in a"));
        }
        Ok(coded)
    };
    let coded = coded_as(first)?;
    for &other in used.iter().skip(1) {
        let (a, b) = (movie.describe(index, first)?, movie.describe(index, other as usize)?);
        if coded_as(other as usize)? != coded || (a.width, a.height) != (b.width, b.height) {
            let message = format!("the configuration of the decoder changes within track {}, which {} cannot state; an MP4 or MOV file can", track.number, format.name());
            return Err(unsupported("unsupported_combination", &message));
        }
    }
    Ok((coded, first))
}

// ===================== The description of a track =====================

fn greatest_common(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a.max(1)
}

/// How many columns and rows a `clap` box hides: left, top, right, bottom. `None` if
/// these are no whole numbers.
fn cropped(clap: &[u8], width: u32, height: u32) -> Option<[u64; 4]> {
    let field = |at: usize| Some(u32_at(clap, 4 * at)? as i32 as i128);
    let side = |at: usize, whole: u32| {
        let (size, below, moved, unit) = (field(at)?, field(at + 1)?, field(at + 4)?, field(at + 5)?);
        // Twice what is hidden in front: the rest of the size, and the distance of
        // the centres.
        let (a, b) = ((whole as i128 * below - size) * unit + 2 * moved * below, 2 * below * unit);
        let (front, size) = (Some(a / b.max(1)).filter(|front| b > 0 && *front >= 0 && front * b == a)?, size / below);
        let back = whole as i128 - size - front;
        (size * below == field(at)? && size > 0 && back >= 0).then_some((front as u64, back as u64))
    };
    let ((left, right), (top, bottom)) = (side(0, width)?, side(2, height)?);
    Some([left, top, right, bottom])
}

/// The element `Video`. What it cannot state is added to `left_out`.
///
/// `is_read`: then it has only what a movie tells that was read from such a file.
fn pictures(movie: &Movie, index: usize, entry: usize, format: Format, is_read: bool, left_out: &mut Vec<String>) -> R<Vec<u8>> {
    let track = &movie.tracks[index];
    let d = &movie.moov[track.entries[entry].1.clone()];
    let content = |name: &[u8; 4]| entry_content(d, track.stsd_version, false, name);
    let stated = movie.describe(index, entry)?;
    let (width, height) = (stated.width.unwrap_or(0), stated.height.unwrap_or(0));
    if width == 0 || height == 0 {
        return Err(unsupported("unsupported_combination", &format!("track {} does not state the size of its pictures", track.number)));
    }
    let mut leave_out = |name: &str| left_out.push(format!("moov/trak[{}]/mdia/minf/stbl/stsd/{name}", track.number));
    let mut fields = Vec::new();
    match content(b"fiel") {
        Some(&[2, order]) => {
            let order = Some(order as u64).filter(|order| format == Format::Matroska && matches!(order, 1 | 6 | 9 | 14));
            if order.is_none() {
                leave_out("fiel");
            }
            fields.extend((order.is_some() || !is_read).then(|| unsigned(0x9A, 1)));
            fields.extend(order.map(|order| unsigned(0x9D, order)));
        }
        Some(&[1, _]) => fields.push(unsigned(0x9A, 2)),
        _ => {}
    }
    fields.extend([unsigned(0xB0, width as u64), unsigned(0xBA, height as u64)]);
    fields.extend(content(b"mkvf").map(|code| binary(0x2E_B524, code)));
    let hidden = content(b"clap").and_then(|clap| cropped(clap, width, height));
    if content(b"clap").is_some() && hidden.is_none() {
        leave_out("clap");
    }
    let hidden = hidden.unwrap_or_default();
    for (id, count) in [0x54CC, 0x54BB, 0x54DD, 0x54AA].into_iter().zip(hidden) {
        fields.extend((count > 0).then(|| unsigned(id, count)));
    }
    let (width, height) = (width as u64 - hidden[0] - hidden[2], height as u64 - hidden[1] - hidden[3]);

    let (matrix, across, down) = movie.display(index).unwrap_or(([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0], 0.0, 0.0));
    // A track can state the shape of its pixels by its size alone.
    let by_size = || {
        let differs = across >= 1.0 && down >= 1.0 && (across * height as f64 / down - width as f64).abs() > 0.5;
        let fields = [across, down].map(|size| (size * 65536.0) as u64);
        differs.then(|| (fields[0] * height, fields[1] * width))
    };
    let shape = stated.pixel.map(|(a, b)| (a as u64, b as u64)).or_else(by_size).filter(|(a, b)| a != b);
    if let Some((a, b)) = shape {
        let common = greatest_common(a, b);
        let (a, b) = (a / common, b / common);
        let (width, height, unit) = match (width * a % b, height * b % a) {
            (0, _) => (width * a / b, height, 0),
            (_, 0) => (width, height * b / a, 0),
            _ => {
                let common = greatest_common(width * a, height * b);
                (width * a / common, height * b / common, 3)
            }
        };
        fields.extend([unsigned(0x54B0, width), unsigned(0x54BA, height)]);
        fields.extend((unit > 0).then(|| unsigned(0x54B2, unit)));
    }

    let mut colors = Vec::new();
    match content(b"colr") {
        Some(d) if d.starts_with(b"nclx") || d.starts_with(b"nclc") => {
            let number = |at: usize| d.get(at..at + 2).map_or(2, |d| u16::from_be_bytes([d[0], d[1]]) as u64);
            // `nclc` has no range, and is for the limited one.
            let is_full = d.get(10).is_some_and(|last| last & 0x80 != 0);
            // 2 is for an unknown value.
            if is_full || [4, 6, 8].map(number) != [2; 3] {
                colors.extend([unsigned(0x55B1, number(8)), unsigned(0x55B9, if is_full { 2 } else { 1 })]);
                colors.extend([unsigned(0x55BA, number(6)), unsigned(0x55BB, number(4))]);
            }
        }
        Some(_) => leave_out("colr"),
        None => {}
    }
    if let Some(&[a, b, c, d]) = content(b"clli").filter(|d| **d != [0; 4]) {
        let [most, average] = [[a, b], [c, d]].map(|d| u16::from_be_bytes(d) as u64);
        // 0 is for an unknown value.
        colors.extend([unsigned(0x55BC, most), unsigned(0x55BD, average)]);
    }
    if let Some(d) = content(b"mdcv").filter(|d| d.len() == 24) {
        let place = |at: usize| u16::from_be_bytes([d[at], d[at + 1]]) as f64 / 50_000.0;
        let light = |at: usize| u32_at(d, at).unwrap_or(0) as f64 / 10_000.0;
        // Red comes first here, and last there.
        let values = [place(8), place(10), place(0), place(2), place(4), place(6), place(12), place(14), light(16), light(20)];
        colors.push(master(0x55D0, (0x55D1..).zip(values).map(|(id, value)| float(id, value))));
    }
    if !colors.is_empty() {
        fields.push(master(0x55B0, colors));
    }

    let roll = match orientation_of(&matrix) {
        Some(Orientation { is_turned: false, is_mirrored: (false, false) }) => 0.0,
        Some(Orientation { is_turned: true, is_mirrored: (true, false) }) => 90.0,
        Some(Orientation { is_turned: false, is_mirrored: (true, true) }) => 180.0,
        Some(Orientation { is_turned: true, is_mirrored: (false, true) }) => -90.0,
        _ => {
            let message = format!(
                "track {} is mirrored or turned by an angle that is no multiple of 90 degrees, which {} cannot state; \
                 `convert --upright` turns the pictures themselves", track.number, format.name());
            return Err(unsupported("unsupported_combination", &message));
        }
    };
    if roll != 0.0 {
        fields.push(master(0x7670, [unsigned(0x7671, 0), float(0x7675, roll)]));
    }
    for name in [b"dvcC", b"dvvC", b"st3d", b"sv3d", b"amve", b"cclv"] {
        if content(name).is_some() {
            leave_out(&String::from_utf8_lossy(name));
        }
    }
    Ok(master(0xE0, fields))
}

pub(super) fn language(movie: &Movie, track: &Track) -> (String, Option<String>) {
    let mdhd = find(&track.mdia, b"mdhd").map_or(&[][..], |b| body(&movie.moov, b));
    let at = if mdhd.first() == Some(&1) { 32 } else { 20 };
    let code = mdhd.get(at..at + 2).map_or(0, |d| u16::from_be_bytes([d[0], d[1]]));
    // Smaller numbers are languages of the old Macintosh.
    let letters = [10, 5, 0].map(|shift| (code >> shift & 0x1F) as u8 + 0x60);
    let code = Some(letters).filter(|letters| code >= 0x400 && letters.iter().all(u8::is_ascii_lowercase));
    let code = code.map_or("und".to_string(), |letters| String::from_utf8_lossy(&letters).into_owned());
    // This format uses the older codes, where they differ.
    let code = OTHER_CODES.split(' ').find_map(|known| known.strip_suffix(&*code)).map_or(code.clone(), str::to_string);
    let tag = find(&track.mdia, b"elng").and_then(|b| body(&movie.moov, b).get(4..)).map(|tag| {
        String::from_utf8_lossy(tag.split(|byte| *byte == 0).next().unwrap_or_default()).into_owned()
    });
    (code, tag.filter(|tag| !tag.is_empty()))
}

/// The name of a track, unless it is one that programs give to all tracks of a kind.
pub(super) fn track_name(movie: &Movie, track: &Track) -> String {
    let text = find(&track.mdia, b"hdlr").and_then(|b| body(&movie.moov, b).get(24..)).unwrap_or_default();
    // QuickTime states the length in front.
    let text = match text.split_first() {
        Some((&count, rest)) if count > 0 && count as usize == rest.len() => rest,
        _ => text,
    };
    let text = String::from_utf8_lossy(text.split(|byte| *byte == 0).next().unwrap_or_default()).into_owned();
    let is_common = text.to_ascii_lowercase().ends_with("handler") || text.starts_with("Core Media ");
    if is_common { String::new() } else { text }
}

// ===================== The blocks =====================

/// What lies between the head of a block and what follows its frame.
#[derive(Debug, Clone, PartialEq)]
enum Payload {
    /// So many samples of the movie from this one on.
    Samples(usize, usize),
    Text(Vec<u8>),
}

#[derive(Debug, Clone)]
struct Block {
    /// The position in the list of the tracks that are written.
    track: usize,
    payload: Payload,
    size: u64,
    /// In ticks. That of the track's delay is part of it.
    time: i64,
    /// No block of the track behind this one has an earlier time.
    least: i64,
    duration: Option<u64>,
    /// What is not played of its end, or as a negative number, of its start, in
    /// nanoseconds.
    discarded: i64,
    is_sync: bool,
}

/// How many samples the frames of sound have for a decoder, where the movie can state
/// something else.
#[derive(Default)]
struct Lengths {
    /// Of each frame. Empty if the movie states the right lengths.
    each: Vec<u32>,
    /// Of the last frame, which is often stated shorter.
    last: Option<(usize, u32)>,
    rate: u32,
}

impl Lengths {
    fn of(&self, number: usize, clock: Clock) -> Option<i128> {
        let last = self.last.filter(|last| last.0 == number).map(|last| last.1);
        self.each.get(number).copied().or(last).map(|length| clock.ticks(length as i64, self.rate))
    }
}

/// A track of the output.
struct Lane {
    /// Its number in the movie.
    index: usize,
    coded: Coded,
    entry: usize,
    /// Nanoseconds.
    delay: u64,
    period: Option<u64>,
    lengths: Lengths,
    /// How many samples are written, and for how long the track plays something.
    samples: usize,
    duration: f64,
}

fn cannot_play(track: &Track, format: Format, what: &str) -> PErr {
    let message = format!("track {} {what}, which {} cannot state; an MP4 or MOV file can", track.number, format.name());
    unsupported("unsupported_edit_list", &message)
}

/// The blocks of a track of which nothing is played.
fn nothing(track: &Track, format: Format) -> R<Vec<Block>> {
    match track.samples.count() {
        0 => Ok(Vec::new()),
        _ => Err(cannot_play(track, format, "plays nothing of what it contains")),
    }
}

/// The time between two frames, in nanoseconds, if it is always the same. The last one
/// may be shorter or longer.
fn period(track: &Track) -> Option<u64> {
    let (last, runs) = track.samples.durations().runs().split_last()?;
    let first = runs.first().map_or(last.1, |run| run.1);
    let is_even = runs.iter().all(|run| run.1 == first) && (last.1 == first || last.0 == 1);
    (is_even && first > 0).then(|| (2 * first as u64 * SECOND as u64 + track.timescale as u64) / (2 * track.timescale as u64))
}

impl Lane {
    /// The blocks of a track of pictures.
    fn pictures(&mut self, track: &Track, line: &Timeline, format: Format) -> R<Vec<Block>> {
        let (clock, samples) = (line.clock(), &track.samples);
        let ticks = |time| clock.units(time, TICKS) as i64;
        let places: Vec<i64> = samples.iter().map(|sample| sample.composition()).collect();
        let mut times: Vec<Option<Shown>> = vec![None; samples.count()];
        let mut before: Option<Shown> = None;
        for shown in line.shown() {
            if let Some(last) = before {
                if last.sample == shown.sample && last.end == shown.start {
                    times[shown.sample].iter_mut().for_each(|time| time.end = shown.end);
                    before = Some(shown);
                    continue;
                }
                if places[shown.sample] <= places[last.sample] {
                    return Err(cannot_play(track, format, "plays parts more than once or in another order"));
                }
                if ticks(shown.start) - ticks(last.end) > 1 {
                    return Err(cannot_play(track, format, "shows nothing for a while between its pictures"));
                }
            }
            times[shown.sample] = Some(shown);
            before = Some(shown);
        }
        let Some(last) = before else { return nothing(track, format) };
        let hidden = times.iter().filter(|time| time.is_none()).count();
        if hidden > 0 {
            let message = format!(
                "track {} has {hidden} pictures that are decoded and not shown, which {} cannot state; begin at a key frame and \
                 end in front of one, or write an MP4 or MOV file",
                track.number,
                format.name()
            );
            return Err(unsupported("unsupported_edit_list", &message));
        }
        let first = line.shown().next().map_or(0, |shown| shown.start);
        self.period = period(track).filter(|period| {
            // Whether it leads to the times.
            line.shown().zip(0..).all(|(shown, number)| {
                let distance = clock.units(shown.start - first, SECOND) - number * *period as i128;
                distance.abs() <= number / 2 + (SECOND / track.timescale.min(SECOND)) as i128 + 1
            })
        });
        let mut blocks = Vec::with_capacity(times.len());
        let facts = samples.sizes().from(0).zip(samples.syncs().from(0));
        for (number, (shown, (size, is_sync))) in times.iter().flatten().zip(facts).enumerate() {
            let time = ticks(shown.start);
            let size = (size as u64).checked_sub(self.coded.header as u64);
            let size = size.ok_or_else(|| corrupt("invalid_bitstream", &format!("sample {number} of track {} is too short", track.number)))?;
            let duration = Some(ticks(shown.end) - time).filter(|length| number == last.sample && *length > 0);
            blocks.push(Block { time, duration: duration.map(|length| length as u64), is_sync, ..Block::new(Payload::Samples(number, 1), size) });
        }
        Ok(blocks)
    }

    /// The blocks of a track of sound.
    fn sound(&mut self, movie: &Movie, line: &Timeline, format: Format) -> R<Vec<Block>> {
        let track = &movie.tracks[self.index];
        let (clock, samples) = (line.clock(), &track.samples);
        let ticks = |time: i128| clock.units(time, TICKS) as i64;
        let nanoseconds = |time: i128| clock.units(time, SECOND) as i64;
        if self.is_uncompressed(track) {
            // A movie has a sample for each point in time. Only those that are heard are
            // written, in blocks of up to 40 ms.
            let most = (track.timescale as usize / 25).max(1);
            let (mut blocks, mut end) = (Vec::new(), None);
            for Stretch { first, count, start, .. } in stretches(line, track.timescale) {
                if blocks.last().is_some_and(|last: &Block| matches!(last.payload, Payload::Samples(before, _) if before >= first)) {
                    return Err(cannot_play(track, format, "plays parts more than once or in another order"));
                }
                // Readers take a pause of less than half a block for a rounded time.
                let pause = end.map_or(0, |end: i128| clock.units(start - end, track.timescale)).max(0) as usize;
                let mut at = 0;
                while at < count {
                    let most = if at == 0 && pause > 0 { most.min(pause.div_ceil(2) + pause) } else { most };
                    let (from, number) = (first + at, most.min(count - at));
                    let time = ticks(start + clock.ticks(at as i64, track.timescale));
                    blocks.push(Block { time, ..Block::new(Payload::Samples(from, number), samples.bytes(from..from + number)) });
                    at += number;
                }
                end = Some(start + clock.ticks(count as i64, track.timescale));
            }
            return if blocks.is_empty() { nothing(track, format) } else { Ok(blocks) };
        }

        self.period = period(track);
        self.lengths = self.lengths(movie, track)?;
        let places: Vec<i64> = samples.iter().map(|sample| sample.composition()).collect();
        let all = heard(track, line, &self.lengths);
        let Some(first) = all.first() else { return nothing(track, format) };
        let between = |from: usize, to: usize| clock.ticks(places[to] - places[from], track.timescale);
        // The delay covers all that is not heard in front of the first sound. Readers count it
        // by the frames.
        let length_of = |number: usize, stated: u32| self.lengths.of(number, clock).unwrap_or(clock.ticks(stated as i64, track.timescale));
        let in_front: i128 = samples.durations().from(0).take(first.sample).enumerate().map(|(number, stated)| length_of(number, stated)).sum();
        let delay = first.start - first.begins + in_front;
        let mut begins_at = first.begins - in_front;
        self.delay = nanoseconds(delay) as u64;
        let mut blocks: Vec<Block> = Vec::with_capacity(samples.count());
        let (mut next, mut last) = (0, None::<&Heard>);
        let (near, mut reader) = (clock.ticks(2, TICKS) + clock.ticks(1, self.lengths.rate.max(1)), None::<Reader>);
        let facts = samples.sizes().from(0).zip(samples.durations().from(0));
        for (number, (size, stated)) in facts.enumerate() {
            let length = length_of(number, stated);
            let (time, discarded) = match all.get(next).filter(|heard| heard.sample == number) {
                Some(heard) => {
                    let front = if next == 0 { 0 } else { (heard.start - heard.begins).max(0) };
                    let mut back = (heard.begins + length - heard.end).max(0);
                    if back <= clock.ticks(2, TICKS) && follows(heard, all.get(next + 1)) {
                        // The times of a movie are rounded, too.
                        back = 0;
                    }
                    if nanoseconds(front) > 0 && nanoseconds(back) > 0 {
                        return Err(cannot_play(track, format, "plays only the middle of a frame of sound"));
                    }
                    let stated = clock.ticks(ticks(heard.begins + delay), TICKS) - delay;
                    let begins = match &reader {
                        Some(reader) if self.lengths.rate > 0 && (stated - reader.next).abs() > near => {
                            // So short a pause could be a clock that drifts. That something of
                            // the frame in front of it is not heard, if only for a nanosecond,
                            // tells that it is none.
                            if !reader.is_cut && front == 0 && (stated - reader.next).abs() <= length / 2 + near {
                                match blocks.last_mut() {
                                    Some(before) if before.discarded == 0 => before.discarded = 1,
                                    _ => return Err(cannot_play(track, format, "has a pause of a few milliseconds behind a frame that is not heard from its start")),
                                }
                            }
                            let start = stated + front;
                            if (start - reader.end).abs() <= near { reader.end - front } else { stated }
                        }
                        Some(reader) => reader.next,
                        None => stated,
                    };
                    reader = Some(Reader { next: begins + length, end: begins + length - back, is_cut: back > 0 });
                    (next, last) = (next + 1, Some(heard));
                    (heard.begins, nanoseconds(back) - nanoseconds(front))
                }
                None if last.is_none() => {
                    let begins = reader.map_or(clock.ticks(ticks(begins_at + delay), TICKS) - delay, |reader| reader.next);
                    reader = Some(Reader { next: begins + length, end: i128::MIN / 2, is_cut: false });
                    begins_at += length;
                    (begins_at - length, 0)
                }
                None => {
                    if let Some(reader) = &mut reader {
                        (reader.next, reader.is_cut) = (reader.next + length, true);
                    }
                    // When it would be heard. That does not count, but it is not later than
                    // what follows.
                    let natural = last.map(|last| last.begins + between(last.sample, number));
                    let time = natural.into_iter().chain(all.get(next).map(|next| next.begins)).min().unwrap_or(0);
                    (time, nanoseconds(length).max(1))
                }
            };
            blocks.push(Block { time: ticks(time + delay), discarded, ..Block::new(Payload::Samples(number, 1), size as u64) });
        }
        if self.lengths.rate == 0 && blocks.iter().rev().skip(1).any(|block| block.discarded != 0) {
            return Err(cannot_play(track, format, "is cut within its frames, which do not tell how long they are"));
        }
        // The frames themselves do not tell how long they are, or not to OMVA.
        if let (b"mkv ", Some(last)) = (&track.entries[self.entry].0, last) {
            let length = ticks(last.end - last.begins).max(1) as u64;
            blocks.iter_mut().filter(|block| block.payload == Payload::Samples(last.sample, 1)).for_each(|block| block.duration = Some(length));
        }
        if all.windows(2).any(|pair| pair[1].sample <= pair[0].sample) {
            return Err(cannot_play(track, format, "plays parts more than once or in another order"));
        }
        Ok(blocks)
    }

    /// How long the frames are for a decoder. They are only read if the movie does not
    /// state the same length for all, or not that of the first one.
    fn lengths(&self, movie: &Movie, track: &Track) -> R<Lengths> {
        let samples = &track.samples;
        let Some((first, size)) = samples.durations().from(0).next().zip(samples.sizes().from(0).next()) else { return Ok(Lengths::default()) };
        let Coded { codec, private, .. } = &self.coded;
        let stated = track.sample_rate.unwrap_or(track.timescale);
        let length = |number: usize, size: u32| R::Ok(frame_length(codec, private, stated, &start_of(movie, track, number, size)?, size));
        let Some((count, rate)) = length(0, size)?.filter(|length| length.1 > 0) else { return Ok(Lengths::default()) };
        let (last, count_of_first) = (samples.count() - 1, count);
        let is_right = count as u64 * track.timescale as u64 == first as u64 * rate as u64;
        let (mut each, mut behind) = (Vec::new(), None);
        for (number, (size, duration)) in samples.sizes().from(0).zip(samples.durations().from(0)).enumerate() {
            if is_right && each.is_empty() && duration == first {
                continue;
            }
            let count = length(number, size)?.map_or_else(|| (duration as u64 * rate as u64 / track.timescale as u64) as u32, |length| length.0);
            if is_right && each.is_empty() && number == last {
                behind = Some((last, count));
                continue;
            }
            // Those in front of it are all alike.
            if each.is_empty() {
                each = Vec::with_capacity(samples.count());
                each.resize(number, count_of_first);
            }
            each.push(count);
        }
        Ok(Lengths { each, last: behind, rate })
    }

    fn is_uncompressed(&self, track: &Track) -> bool {
        let is_law = self.coded.codec == "A_MS/ACM" && matches!(self.coded.private[..], [6 | 7, 0, ..]);
        (self.coded.codec.starts_with("A_PCM/") || is_law) && track.samples.durations().runs().iter().all(|run| run.1 == 1)
    }

    /// The blocks of a track with texts. What is not written is added to `left_out`.
    fn texts(&mut self, movie: &Movie, line: &Timeline, format: Format, left_out: &mut Vec<String>) -> R<Vec<Block>> {
        let track = &movie.tracks[self.index];
        let ticks = |time| line.clock().units(time, TICKS) as i64;
        let mut blocks: Vec<Block> = Vec::new();
        let (mut before, mut has_more) = (None::<Shown>, false);
        for shown in line.shown() {
            if let Some(last) = before.filter(|last| last.sample == shown.sample && last.end == shown.start) {
                before = Some(Shown { start: last.start, ..shown });
                let Some(block) = blocks.last_mut().filter(|block| block.time == ticks(last.start)) else { continue };
                block.duration = Some((ticks(shown.end) - block.time).max(1) as u64);
                continue;
            }
            before = Some(shown);
            let Some(text) = subtitle(movie, self.index, shown.sample)? else {
                let message = format!("the subtitle at {:.3} s of track {} cannot be read", line.clock().seconds(shown.start), track.number);
                return Err(corrupt("invalid_subtitles", &message));
            };
            has_more |= text.has_more;
            if text.shown.text.trim().is_empty() {
                continue;
            }
            let is_web = format == Format::WebM;
            let styled = subtitles::styled(&text.shown.text, &text.shown.styles, is_web);
            // A text can look like a tag.
            let (cue, removed) = subtitles::cue(0, 1, &styled, is_web)?;
            let is_same = cue.is_some_and(|cue| cue.text == text.shown.text && cue.styles == text.shown.styles) && removed == 0;
            if !is_same {
                let message = format!(
                    "the subtitle at {:.3} s of track {} contains characters that readers of {} would take for a style",
                    line.clock().seconds(shown.start), track.number, format.name()
                );
                return Err(unsupported("unsupported_combination", &message));
            }
            let content = if is_web { format!("\n\n{styled}") } else { styled }.into_bytes();
            let (time, size) = (ticks(shown.start), content.len() as u64);
            let duration = Some((ticks(shown.end) - time).max(1) as u64);
            blocks.push(Block { time, duration, ..Block::new(Payload::Text(content), size) });
        }
        if has_more {
            left_out.push(format!("moov/trak[{}]: colours, sizes and positions of subtitles", track.number));
        }
        Ok(blocks)
    }
}

/// What is heard of a frame of sound, and when it would begin if it was heard as a whole.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Heard {
    sample: usize,
    begins: i128,
    start: i128,
    end: i128,
}

/// Where a reader of the file is behind a frame: when the next one would begin, when the
/// sound ends, and whether something of it is not heard.
#[derive(Clone, Copy)]
struct Reader {
    next: i128,
    end: i128,
    is_cut: bool,
}

/// Whether the next frame is heard from its start, as soon as this one ends.
fn follows(heard: &Heard, next: Option<&Heard>) -> bool {
    next.is_some_and(|next| next.sample == heard.sample + 1 && next.begins == heard.end && next.start == heard.end)
}

/// `lengths`: what lies behind the end of a frame is silence, and no part of it.
fn heard(track: &Track, line: &Timeline, lengths: &Lengths) -> Vec<Heard> {
    let places: Vec<i64> = track.samples.iter().map(|sample| sample.composition()).collect();
    let mut all: Vec<Heard> = Vec::new();
    for Shown { sample, start, end } in line.shown() {
        let moved = line.piece_at(start).map_or(0, |piece| piece.start - piece.media);
        let begins = moved + line.clock().ticks(places[sample], track.timescale);
        match all.last_mut() {
            Some(last) if last.sample == sample && last.end == start && last.begins == begins => last.end = end,
            _ => all.push(Heard { sample, begins, start, end }),
        }
    }
    all.retain(|heard| lengths.of(heard.sample, line.clock()).is_none_or(|length| heard.start < heard.begins + length));
    all
}

/// Samples of uncompressed sound that are heard one after another.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Stretch {
    first: usize,
    count: usize,
    start: i128,
    end: i128,
}

/// What is heard without a pause. Pauses count if they add up to more than two ticks.
fn stretches(line: &Timeline, rate: u32) -> Vec<Stretch> {
    let near = line.clock().ticks(2, TICKS);
    // When the next one begins if all pauses are left out.
    let behind = |last: &Stretch| last.start + line.clock().ticks(last.count as i64, rate);
    let mut all: Vec<Stretch> = Vec::new();
    for run in line.runs() {
        let Shown { sample, start, end } = run.first;
        let until = start + (end - start) * run.count as i128;
        match all.last_mut() {
            Some(last) if last.first + last.count == sample && (start - behind(last)).abs() <= near => {
                last.count += run.count;
                last.end = until;
            }
            _ => all.push(Stretch { first: sample, count: run.count, start, end: until }),
        }
    }
    all
}

// ===================== Texts and chapters =====================

struct Text {
    shown: subtitles::Shown,
    /// Whether it states more about its look than styles.
    has_more: bool,
}

/// The text of a sample of the type `tx3g` or `text` (3GPP TS 26.245, §5.17). `None` if
/// it is damaged or has an unknown encoding.
fn text_of(movie: &Movie, track: usize, sample: usize) -> R<Option<Text>> {
    let Some(place) = movie.tracks[track].samples.places(sample..sample + 1).next_row(u64::MAX, 1) else { return Ok(None) };
    if place.bytes > LONGEST_TEXT {
        return Ok(None);
    }
    let mut d = vec![0; place.bytes as usize];
    movie.read(place.offset, &mut d)?;
    let entry = movie.tracks[track].samples.entries().from(sample).next().unwrap_or(0) as usize;
    let Some((typ, at)) = movie.tracks[track].entries.get(entry) else { return Ok(None) };
    Ok(read_text(&d, TextLook::of(typ, &movie.moov[at.clone()])))
}

/// A subtitle without its empty lines, which would end it in a file.
fn subtitle(movie: &Movie, track: usize, sample: usize) -> R<Option<Text>> {
    Ok(text_of(movie, track, sample)?.map(|text| Text { shown: without_empty_lines(&text.shown), ..text }))
}

fn without_empty_lines(shown: &subtitles::Shown) -> subtitles::Shown {
    let mut styles = shown.styles.iter().peekable();
    let mut kept: Vec<(char, u8)> = Vec::new();
    let mut at = 0;
    for line in shown.text.split('\n') {
        let is_empty = line.trim().is_empty();
        // The line break in front of a line has the style that it had.
        for c in line.chars().chain(['\n']) {
            while styles.peek().is_some_and(|style| style.0.end <= at) {
                styles.next();
            }
            let style = styles.peek().filter(|style| style.0.start <= at).map_or(0, |style| style.1);
            kept.extend((!is_empty).then_some((c, style)));
            at += 1;
        }
    }
    kept.pop();
    let (text, faces): (String, Vec<u8>) = kept.into_iter().unzip();
    subtitles::Shown { text, styles: styles_of(&faces) }
}

/// The styles of a text whose characters have these.
fn styles_of(faces: &[u8]) -> Vec<subtitles::Style> {
    let mut at = 0;
    let runs = faces.chunk_by(|a, b| a == b).map(|run| {
        at += run.len();
        (at - run.len()..at, run[0])
    });
    runs.filter(|run| run.1 != 0).collect()
}

/// How the sample entry of a text says it looks.
struct TextLook {
    /// The style of characters for which a sample states none.
    face: u8,
    has_more: bool,
    /// Whether samples state styles as 3GPP TS 26.245 defines it.
    is_timed_text: bool,
}

impl TextLook {
    fn of(typ: &[u8; 4], d: &[u8]) -> TextLook {
        let is_timed_text = typ == b"tx3g";
        // Behind the header of the box, 8 bytes that all entries have. Then the flags, the
        // place of the text, its background, a rectangle, and the style.
        let fields = d.get(16..).unwrap_or_default();
        let face = if is_timed_text { fields.get(24) } else { fields.get(33) };
        let is = |at: usize, usual: &[u8]| fields.get(at..at + usual.len()).is_none_or(|found| found == usual);
        let is_usual = is_timed_text && is(0, &[0, 0, 0, 0, 1, 0xFF]) && is(9, &[0]) && is(26, &[0xFF; 4]);
        TextLook { face: face.unwrap_or(&0) & (BOLD | ITALIC | UNDERLINED), has_more: !is_usual, is_timed_text }
    }
}

fn read_text(d: &[u8], look: TextLook) -> Option<Text> {
    if d.is_empty() {
        return Some(Text { shown: subtitles::Shown { text: String::new(), styles: Vec::new() }, has_more: false });
    }
    let (length, rest) = d.split_first_chunk::<2>()?;
    let (text, rest) = rest.split_at_checked(u16::from_be_bytes(*length) as usize)?;
    let text = match text {
        [0xFE, 0xFF, units @ ..] if units.len() % 2 == 0 => {
            char::decode_utf16(units.chunks_exact(2).map(|unit| u16::from_be_bytes([unit[0], unit[1]]))).collect::<Result<String, _>>().ok()?
        }
        text => String::from_utf8(text.to_vec()).ok()?,
    };
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let count = text.chars().count();
    let (mut faces, mut stated, mut has_more) = (vec![look.face; count], vec![false; count], look.has_more);
    for b in parse_boxes_full(rest, 0, rest.len()).ok()? {
        let content = &rest[b.body_start..b.end];
        if &b.typ != b"styl" || !look.is_timed_text {
            has_more = true;
            continue;
        }
        let (number, records) = content.split_first_chunk::<2>()?;
        for r in records.chunks_exact(12).take(u16::from_be_bytes(*number) as usize) {
            let [from, to] = [0, 2].map(|at| u16::from_be_bytes([r[at], r[at + 1]]) as usize);
            let to = to.min(count);
            if from >= to {
                continue;
            }
            // Two styles for one character are not allowed.
            if stated[from..to].contains(&true) {
                return None;
            }
            stated[from..to].fill(true);
            faces[from..to].fill(r[6] & (BOLD | ITALIC | UNDERLINED));
        }
    }
    Some(Text { shown: subtitles::Shown { text, styles: styles_of(&faces) }, has_more })
}

/// The names of the boxes outside of the movie that say something.
pub fn other_boxes(movie: &Movie) -> impl Iterator<Item = String> + '_ {
    movie.boxes.iter().filter(|b| !matches!(&b.typ, b"ftyp" | b"moov" | b"mdat" | b"free" | b"skip" | b"wide")).map(|b| crate::movie::text(&b.typ))
}

/// The tracks to which the tracks of the movie refer for their chapters.
pub(super) fn chapter_tracks(movie: &Movie) -> Vec<usize> {
    let mut found = Vec::new();
    for track in &movie.tracks {
        let Some(b) = find(&track.trak, b"tref") else { continue };
        let boxes = parse_boxes_full(&movie.moov, b.body_start, b.end).unwrap_or_default();
        let ids = boxes.iter().filter(|b| &b.typ == b"chap").flat_map(|b| body(&movie.moov, b).chunks_exact(4));
        found.extend(ids.filter_map(|id| movie.tracks.iter().position(|track| track.id.to_be_bytes() == id)));
    }
    found
}

/// The chapters: when each begins, in nanoseconds, and its title.
fn chapters(movie: &Movie, clock: Clock, left_out: &mut Vec<String>) -> R<Vec<(u64, String)>> {
    let nanoseconds = (SECOND / chapters::TIMESCALE) as u64;
    let Some(marks) = marks(movie) else {
        left_out.push("moov/udta/chpl".to_string());
        return Ok(Vec::new());
    };
    let marks: Vec<_> = marks.iter().map(|mark| (mark.start.saturating_mul(nanoseconds), String::from_utf8_lossy(mark.title).into_owned())).collect();
    if !marks.is_empty() {
        return Ok(marks);
    }
    // QuickTime has a track of texts instead.
    let Some(index) = chapter_tracks(movie).into_iter().find(|&index| &movie.tracks[index].handler == b"text") else { return Ok(marks) };
    let mut found: Vec<(u64, String)> = Vec::new();
    for shown in movie.timeline(index, clock).shown() {
        let Some(text) = text_of(movie, index, shown.sample)? else {
            left_out.push(format!("moov/trak[{}]", movie.tracks[index].number));
            return Ok(Vec::new());
        };
        found.push((clock.units(shown.start, SECOND).max(0) as u64, text.shown.text));
    }
    Ok(found)
}

// ===================== The file =====================

/// The blocks of one cluster.
struct Cluster {
    blocks: Range<usize>,
    time: i64,
    /// The bytes of its content.
    size: u64,
}

impl Block {
    fn new(payload: Payload, size: u64) -> Block {
        Block { track: 0, payload, size, time: 0, least: 0, duration: None, discarded: 0, is_sync: true }
    }

    /// What lies in front of the frame and behind it, in a cluster that begins at `time`.
    fn around(&self, time: i64) -> R<(Vec<u8>, Vec<u8>)> {
        let number = self.track as u64 + 1;
        let relative = i16::try_from(self.time - time).map_err(|_| too_far())?;
        let is_simple = self.duration.is_none() && self.discarded == 0;
        let flags = if is_simple && self.is_sync { 0x80 } else { 0 };
        let inner = [&number_of(number)[..], &relative.to_be_bytes(), &[flags]].concat();
        let size = self.size + inner.len() as u64;
        if is_simple {
            return Ok(([head(0xA3, size), inner].concat(), Vec::new()));
        }
        let behind = [
            self.duration.map_or(Vec::new(), |duration| unsigned(0x9B, duration)),
            // No reference makes it a key frame. How far away the picture is does not matter.
            if self.is_sync { Vec::new() } else { signed(0xFB, -1) },
            if self.discarded == 0 { Vec::new() } else { signed(0x75A2, self.discarded) },
        ]
        .concat();
        let block = [head(0xA1, size), inner].concat();
        Ok(([head(0xA0, block.len() as u64 + self.size + behind.len() as u64), block].concat(), behind))
    }
}

fn too_far() -> PErr {
    unsupported("unsupported_combination", "the pictures of a track are stored more than 32 seconds away from the time at which they are shown")
}

/// The number of a track in front of a frame.
fn number_of(track: u64) -> Vec<u8> {
    length(track, (1..8).find(|count| track < (1 << (7 * count)) - 1).unwrap_or(8))
}

/// Divide the blocks, which are in order, among clusters. `guide` is the track whose
/// key frames begin clusters.
fn divide(blocks: &[Block], guide: Option<usize>) -> R<Vec<Cluster>> {
    let mut clusters: Vec<Cluster> = Vec::new();
    for (number, block) in blocks.iter().enumerate() {
        let is_key = block.is_sync && Some(block.track) == guide;
        let fits = clusters.last().is_some_and(|cluster| {
            let lasted = block.time.max(block.least) - cluster.time;
            lasted <= if is_key { TICKS as i64 - 1 } else { LONGEST } && cluster.size < LARGEST
        });
        if !fits {
            let time = block.least.max(0);
            clusters.push(Cluster { blocks: number..number, time, size: unsigned(0xE7, time as u64).len() as u64 });
        }
        if let Some(cluster) = clusters.last_mut() {
            let (front, behind) = block.around(cluster.time)?;
            cluster.size += front.len() as u64 + block.size + behind.len() as u64;
            cluster.blocks.end += 1;
        }
    }
    Ok(clusters)
}

/// The index: where a reader finds the blocks from which it can begin.
fn cues(blocks: &[Block], clusters: &[Cluster], starts: &[u64], guide: Option<usize>, lanes: &[Lane]) -> R<Vec<u8>> {
    let mut points = Vec::new();
    let mut last = vec![None::<i64>; lanes.len()];
    for (cluster, start) in clusters.iter().zip(starts) {
        let mut at = unsigned(0xE7, cluster.time as u64).len() as u64;
        let mut is_first = true;
        for block in &blocks[cluster.blocks.clone()] {
            let (front, behind) = block.around(cluster.time)?;
            let is_text = matches!(block.payload, Payload::Text(_));
            let is_listed = match guide {
                // If all pictures are key frames, two per second are enough.
                Some(guide) => block.track == guide && block.is_sync && last[guide].is_none_or(|last| block.time >= last + TICKS as i64 / 2),
                None => is_first,
            };
            if is_listed || is_text {
                (last[block.track], is_first) = (Some(block.time), false);
                let place = [
                    unsigned(0xF7, block.track as u64 + 1),
                    fixed(0xF1, *start),
                    unsigned(0xF0, at),
                    block.duration.filter(|_| is_text).map_or(Vec::new(), |duration| unsigned(0xB2, duration)),
                ];
                points.push((block.time, master(0xBB, [unsigned(0xB3, block.time.max(0) as u64), master(0xB7, place)])));
            }
            at += front.len() as u64 + block.size + behind.len() as u64;
        }
    }
    points.sort_by_key(|point| point.0);
    Ok(master(0x1C53_BB6B, points.into_iter().map(|point| point.1)))
}

/// A number with eight bytes, whatever its value is.
fn fixed(id: u32, value: u64) -> Vec<u8> {
    element(id, &value.to_be_bytes())
}

fn created(movie: &Movie) -> Option<i64> {
    let header = find(&movie.children, b"mvhd").and_then(|b| Header::read(&movie.moov, b).ok())?;
    // Seconds since 1904 there, nanoseconds since 2001 here.
    let seconds = (header.created as i64).checked_sub(EPOCH).filter(|seconds| *seconds > 0)?;
    seconds.checked_mul(SECOND as i64)
}

/// The boxes about the movie and its tracks that have no place here.
pub(super) fn leave_out(movie: &Movie, tracks: impl IntoIterator<Item = usize>, left_out: &mut Vec<String>) -> Option<String> {
    let d = &movie.moov;
    let inside = |b: &BoxFull, skip: usize| parse_boxes_full(d, b.body_start + skip, b.end).unwrap_or_default();
    let mut title = None;
    for b in movie.children.iter().filter(|b| !matches!(&b.typ, b"mvhd" | b"trak" | b"iods" | b"chpl" | b"mvex")) {
        if &b.typ != b"udta" {
            left_out.push(format!("moov/{}", name(d, b)));
            continue;
        }
        for b in inside(b, 0).iter().filter(|b| &b.typ != b"chpl") {
            // `meta` has a version in most files, but not in those of QuickTime.
            let list = [4, 0].into_iter().map(|skip| inside(b, skip)).find_map(|inner| find(&inner, b"ilst").cloned()).filter(|_| &b.typ == b"meta");
            let Some(list) = list else {
                left_out.push(format!("moov/udta/{}", name(d, b)));
                continue;
            };
            for item in inside(&list, 0) {
                let value = inside(&item, 0).first().and_then(|b| body(d, b).get(8..)).map(|text| String::from_utf8_lossy(text).into_owned());
                match &item.typ {
                    b"\xA9nam" if title.is_none() && value.is_some() => title = value,
                    // The name of the program that wrote the file.
                    b"\xA9too" => {}
                    _ => left_out.push(format!("moov/udta/meta/ilst/{}", name(d, &item))),
                }
            }
        }
    }
    for index in tracks {
        let track = &movie.tracks[index];
        for b in track.trak.iter().filter(|b| matches!(&b.typ, b"udta" | b"meta" | b"load")) {
            left_out.push(format!("moov/trak[{}]/{}", track.number, name(d, b)));
        }
        for group in track.groups.iter().filter(|group| &group.typ != b"roll") {
            left_out.push(format!("moov/trak[{}]/mdia/minf/stbl/sgpd ({})", track.number, crate::movie::text(&group.typ)));
        }
    }
    title
}

/// The element `TrackEntry`.
fn entry(movie: &Movie, lane: &Lane, number: usize, format: Format, left_out: &mut Vec<String>) -> R<Vec<u8>> {
    let track = &movie.tracks[lane.index];
    let kind = match track.kind {
        "video" => 1,
        "audio" => 2,
        _ => 17,
    };
    let (code, tag) = language(movie, track);
    let is_enabled = is_enabled(movie, lane.index);
    let mut fields = vec![unsigned(0xD7, number as u64), unsigned(0x73C5, number as u64), unsigned(0x83, kind)];
    // Of sound and texts, players choose one track.
    fields.extend((kind == 1 && !is_enabled).then(|| unsigned(0xB9, 0)));
    fields.extend([unsigned(0x88, is_enabled as u64), unsigned(0x9C, 0)]);
    fields.extend(lane.period.map(|period| unsigned(0x23E383, period)));
    let name = track_name(movie, track);
    fields.extend((!name.is_empty()).then(|| element(0x536E, name.as_bytes())));
    fields.push(element(0x22B59C, code.as_bytes()));
    fields.extend(tag.filter(|_| format == Format::Matroska).map(|tag| element(0x22B59D, tag.as_bytes())));
    fields.push(element(0x86, lane.coded.codec.as_bytes()));
    fields.extend((!lane.coded.private.is_empty()).then(|| element(0x63A2, &lane.coded.private)));
    fields.extend((lane.delay > 0).then(|| unsigned(0x56AA, lane.delay)));
    match kind {
        1 => fields.push(pictures(movie, lane.index, lane.entry, format, false, left_out)?),
        2 => {
            let stated = movie.describe(lane.index, lane.entry)?;
            if let (Preroll::Samples(count), true) = (track.preroll(&movie.moov), track.has_roll && track.samples.count() > 0) {
                // AAC always needs one frame, so that is nothing to state.
                let average = track.samples.length() as i128 / track.samples.count() as i128;
                let needed = count as i128 * average * SECOND as i128 / track.timescale as i128;
                fields.extend((count > 1 || lane.coded.codec == "A_OPUS").then(|| unsigned(0x56BB, needed as u64)));
            }
            let mut sound = vec![float(0xB5, stated.sample_rate.unwrap_or(track.timescale) as f64), unsigned(0x9F, stated.channels.unwrap_or(1).max(1) as u64)];
            sound.extend(lane.coded.depth.map(|depth| unsigned(0x6264, depth as u64)));
            fields.push(master(0xE1, sound));
        }
        _ => {}
    }
    Ok(master(0xAE, fields))
}

/// Write `movie` as a file of this format into `temporary`, and check it. `not_carried_over`
/// is what is missing in the movie already.
pub fn write(movie: &Movie, format: Format, faststart: bool, temporary: &Temporary, not_carried_over: Vec<String>) -> R<Written> {
    let file = File::of(movie, format, faststart, not_carried_over)?;
    let mut out = BufWriter::with_capacity(1 << 20, &temporary.file);
    let digests = file.emit(|bytes| out.write_all(bytes).map_err(write_failed))?;
    out.flush().map_err(write_failed)?;
    drop(out);
    let checked = readable(Input::open(&temporary.path).and_then(|input| file.check(input, &digests)));
    if !checked.as_ref().is_ok_and(|(_, checks)| checks.iter().all(|check| check.ok)) {
        file.look_for_damage()?;
    }
    let (streams, checks) = checked?;
    Ok(Written { size: file.size, streams, checks, not_carried_over: file.not_carried_over })
}

/// The first bytes of a sample that has `size` bytes.
fn start_of(movie: &Movie, track: &Track, number: usize, size: u32) -> R<Vec<u8>> {
    let mut start = vec![0; size.min(16) as usize];
    let place = track.samples.places(number..number + 1).next_row(u64::MAX, 1);
    movie.read(place.map_or(0, |place| place.offset), &mut start)?;
    Ok(start)
}

/// A file before it is written.
struct File<'a> {
    movie: &'a Movie,
    format: Format,
    clock: Clock,
    lanes: Vec<Lane>,
    blocks: Vec<Block>,
    clusters: Vec<Cluster>,
    title: Option<String>,
    chapters: Vec<(u64, String)>,
    /// What lies in front of the clusters, and behind them.
    front: Vec<u8>,
    back: Vec<u8>,
    size: u64,
    not_carried_over: Vec<String>,
}

impl File<'_> {
    fn of(movie: &Movie, format: Format, faststart: bool, mut not_carried_over: Vec<String>) -> R<File<'_>> {
        let clock = Clock::new(movie.timescales().chain([SECOND]));
        let left_out = &mut not_carried_over;
        let chapters = chapters(movie, clock, left_out)?;
        let for_chapters = chapter_tracks(movie);

        let (mut lanes, mut blocks): (Vec<Lane>, Vec<Block>) = (Vec::new(), Vec::new());
        for (index, track) in movie.tracks.iter().enumerate() {
            let is_text = track.kind == "subtitle" || matches!(&track.handler, b"text" | b"sbtl" | b"subt" | b"clcp");
            if for_chapters.contains(&index) && &track.handler == b"text" && !chapters.is_empty() {
                continue;
            }
            if !is_text && !matches!(track.kind, "video" | "audio") || for_chapters.contains(&index) {
                let name = format!("moov/trak[{}]", track.number);
                if !left_out.contains(&name) {
                    left_out.push(name);
                }
                continue;
            }
            if track.changes_speed() {
                return Err(cannot_play(track, format, "plays a part at another speed"));
            }
            let line = movie.timeline(index, clock);
            line.check_repeats()?;
            let (coded, entry) = match is_text {
                false => codec_of(movie, index, format)?,
                true if track.entries.iter().all(|entry| matches!(&entry.0, b"tx3g" | b"text")) => {
                    let codec = if format == Format::WebM { "D_WEBVTT/SUBTITLES" } else { "S_TEXT/UTF8" };
                    (Coded { codec: codec.to_string(), private: Vec::new(), depth: None, header: 0 }, 0)
                }
                true => return Err(not_written(format, track, "cannot be written to a")),
            };
            let duration = clock.seconds(line.played());
            let mut lane = Lane { index, coded, entry, delay: 0, period: None, lengths: Lengths::default(), samples: 0, duration };
            let mut own = match track.kind {
                "video" => lane.pictures(track, &line, format)?,
                "audio" => lane.sound(movie, &line, format)?,
                _ => lane.texts(movie, &line, format, left_out)?,
            };
            let mut least = i64::MAX;
            for block in own.iter_mut().rev() {
                least = least.min(block.time);
                (block.least, block.track) = (least, lanes.len());
            }
            lane.samples = own.iter().map(|block| if let Payload::Samples(_, count) = block.payload { count } else { 1 }).sum();
            blocks.append(&mut own);
            lanes.push(lane);
        }
        if lanes.is_empty() || lanes.len() > 126 {
            let message = if lanes.is_empty() { "no track of the movie can be written to this format" } else { "the movie has more than 126 tracks" };
            return Err(unsupported("unsupported_combination", message));
        }
        // Pictures before the sound that belongs to them.
        blocks.sort_by_key(|block| (block.least, block.track));
        let guide = lanes.iter().position(|lane| movie.tracks[lane.index].kind == "video");
        let clusters = divide(&blocks, guide)?;

        let title = leave_out(movie, lanes.iter().map(|lane| lane.index), left_out);
        left_out.extend(other_boxes(movie));
        let end = lanes.iter().map(|lane| movie.timeline(lane.index, clock).end()).max().unwrap_or(0);
        let info = [
            Some(unsigned(0x2AD7B1, (SECOND / TICKS) as u64)),
            Some(float(0x4489, clock.units(end, SECOND) as f64 / (SECOND / TICKS) as f64)),
            created(movie).map(|time| element(0x4461, &time.to_be_bytes())),
            title.as_ref().map(|title| element(0x7BA9, title.as_bytes())),
            Some(element(0x4D80, b"OMVA")),
            Some(element(0x5741, b"OMVA")),
        ];
        let info = master(0x1549_A966, info.into_iter().flatten());
        let mut entries = Vec::new();
        for (lane, number) in lanes.iter().zip(1..) {
            entries.push(entry(movie, lane, number, format, left_out)?);
        }
        let tracks = master(0x1654_AE6B, entries);
        let atoms = chapters.iter().zip(1..).map(|((start, title), number)| {
            let shown = master(0x80, [element(0x85, title.as_bytes()), element(0x437C, b"und")]);
            master(0xB6, [unsigned(0x73C4, number), unsigned(0x91, *start), shown])
        });
        let about = if chapters.is_empty() { Vec::new() } else { master(0x1043_A770, [master(0x45B9, atoms)]) };

        let document: &[u8] = if format == Format::WebM { b"webm" } else { b"matroska" };
        let front = [(0x4286, 1), (0x42F7, 1), (0x42F2, 4), (0x42F3, 8)].map(|(id, value)| unsigned(id, value)).concat();
        let header = master(0x1A45_DFA3, [front, element(0x4282, document), unsigned(0x4287, 4), unsigned(0x4285, 2)]);

        // The index has the same size wherever the clusters are.
        let index_size = cues(&blocks, &clusters, &vec![0; clusters.len()], guide, &lanes)?.len() as u64;
        let seek = |places: &[(u32, u64)]| {
            let seek = |&(id, place): &(u32, u64)| master(0x4DBB, [element(0x53AB, &id.to_be_bytes()), fixed(0x53AC, place)]);
            master(0x114D_9B74, places.iter().map(seek))
        };
        let mut parts = vec![(0x1549_A966, info.len() as u64), (0x1654_AE6B, tracks.len() as u64)];
        parts.extend((!about.is_empty()).then_some((0x1043_A770, about.len() as u64)));
        let mut places: Vec<(u32, u64)> = parts.iter().map(|part| (part.0, 0)).chain([(0x1C53_BB6B, 0)]).collect();
        let mut at = seek(&places).len() as u64;
        for (place, part) in places.iter_mut().zip(&parts) {
            place.1 = at;
            at += part.1;
        }
        if faststart {
            places[parts.len()].1 = at;
            at += index_size;
        }
        let mut starts = Vec::with_capacity(clusters.len());
        for cluster in &clusters {
            starts.push(at);
            at += head(0x1F43_B675, cluster.size).len() as u64 + cluster.size;
        }
        if !faststart {
            places[parts.len()].1 = at;
            at += index_size;
        }
        let index = cues(&blocks, &clusters, &starts, guide, &lanes)?;
        let segment = [&0x1853_8067u32.to_be_bytes()[..], &length(at, 8)].concat();
        let size = (header.len() + segment.len()) as u64 + at;

        let mut front = [header, segment, seek(&places), info, tracks, about].concat();
        let mut back = Vec::new();
        if faststart { &mut front } else { &mut back }.extend(index);
        Ok(File { movie, format, clock, lanes, blocks, clusters, title, chapters, front, back, size, not_carried_over })
    }

    /// Pass all bytes of the file to `put`. Returns a digest of the samples of each track,
    /// and behind them that of the file.
    fn emit(&self, mut put: impl FnMut(&[u8]) -> R<()>) -> R<Vec<String>> {
        let mut whole = Digest::new();
        let mut put = |bytes: &[u8]| {
            whole.update(bytes);
            put(bytes)
        };
        let mut digests: Vec<Digest> = self.lanes.iter().map(|_| Digest::new()).collect();
        put(&self.front)?;
        for cluster in &self.clusters {
            put(&head(0x1F43_B675, cluster.size))?;
            put(&unsigned(0xE7, cluster.time as u64))?;
            for block in &self.blocks[cluster.blocks.clone()] {
                let (front, behind) = block.around(cluster.time)?;
                put(&front)?;
                let digest = &mut digests[block.track];
                match &block.payload {
                    Payload::Text(text) => {
                        digest.update(text);
                        put(text)?;
                    }
                    Payload::Samples(first, count) => copy(self.movie, &self.lanes[block.track], *first..first + count, digest, &mut put)?,
                }
                put(&behind)?;
            }
        }
        put(&self.back)?;
        digests.push(whole);
        Ok(digests.into_iter().map(Digest::finish).collect())
    }
}

/// Write the bytes of these samples without what only an MP4 file has in front of them.
fn copy(movie: &Movie, lane: &Lane, samples: Range<usize>, digest: &mut Digest, put: &mut impl FnMut(&[u8]) -> R<()>) -> R<()> {
    let header = lane.coded.header;
    let mut places = movie.tracks[lane.index].samples.places(samples.clone());
    if header == 0 {
        return read_samples(movie, &mut places, samples.len(), digest, None, put);
    }
    let mut frame = Vec::new();
    read_samples(movie, &mut places, samples.len(), digest, None, |bytes| {
        frame.extend(bytes);
        Ok(())
    })?;
    // Its size, and the name of the format.
    let is_header = frame.get(..8) == Some(&[&(frame.len() as u32).to_be_bytes()[..], b"icpf"].concat());
    if !is_header {
        return Err(corrupt("invalid_bitstream", &format!("sample {} of track {} is no frame of ProRes", samples.start, movie.tracks[lane.index].number)));
    }
    put(&frame[header..])
}

// ===================== The verification =====================

fn same(name: String, expected: impl ToString, actual: impl ToString) -> Check {
    let (expected, actual) = (expected.to_string(), actual.to_string());
    Check { name, ok: expected == actual, expected, actual }
}

/// How many of these are alike in front of the first difference.
fn alike<T, U>(name: String, expected: &[T], actual: &[U], is_same: impl Fn(&T, &U) -> bool) -> Check {
    let same_ones = expected.iter().zip(actual).take_while(|(a, b)| is_same(a, b)).count();
    let note = if same_ones == expected.len().min(actual.len()) { String::new() } else { format!(", of which {same_ones} are right") };
    let ok = same_ones == expected.len() && actual.len() == expected.len();
    Check { name, ok, expected: expected.len().to_string(), actual: format!("{}{note}", actual.len()) }
}

impl File<'_> {
    /// An MP4 file states how long a frame of sound is, and this format leaves it to the
    /// frame. If the two differ, or if the frame does not tell, the input is damaged.
    fn look_for_damage(&self) -> R<()> {
        for lane in self.lanes.iter().filter(|lane| self.movie.tracks[lane.index].kind == "audio") {
            let track = &self.movie.tracks[lane.index];
            let last = track.samples.count().saturating_sub(1);
            let sizes = track.samples.sizes();
            for (number, (size, stated)) in sizes.from(0).zip(track.samples.durations().from(0)).enumerate() {
                let start = start_of(self.movie, track, number, size)?;
                let rate = track.sample_rate.unwrap_or(track.timescale);
                let length = frame_length(&lane.coded.codec, &lane.coded.private, rate, &start, size).filter(|_| lane.lengths.each.is_empty());
                let differs = |(count, rate): (u32, u32)| {
                    number < last && (count as i128 * track.timescale as i128 - stated as i128 * rate as i128).abs() > rate.max(track.timescale) as i128
                };
                if lacks_length(&lane.coded.codec, &start, size) || length.is_some_and(differs) {
                    let message = format!("frame {number} of the sound in track {} is damaged: it does not state the length that the file states for it", track.number);
                    return Err(corrupt("invalid_bitstream", &message));
                }
            }
        }
        Ok(())
    }

    /// Read the written file again like any other one, and compare it with the movie.
    fn check(&self, input: Input, digests: &[String]) -> R<(Vec<Stream>, Vec<Check>)> {
        let File { movie, format, lanes, title, chapters, size, .. } = self;
        let found_size = input.length();
        // Much of what is around the frames only helps players, and nothing of OMVA uses it.
        let (mut whole, mut buffer) = (Digest::new(), Vec::new());
        for at in (0..found_size).step_by(BLOCK as usize) {
            buffer.resize((found_size - at).min(BLOCK) as usize, 0);
            input.read_at(at, &mut buffer)?;
            whole.update(&buffer);
        }
        let output = Movie::read_input(input)?;
        // Both clocks count times that are compared.
        let both = Clock::new(movie.timescales().chain(output.timescales()).chain([SECOND]));
        let mut checks = vec![same("stream_count".to_string(), lanes.len(), output.tracks.len())];
        checks.push(same("output_size".to_string(), size, found_size));
        checks.push(same("file_digest".to_string(), digests.last().map_or("", |digest| digest), whole.finish()));
        let mut streams = Vec::new();
        for (number, ((lane, track), written)) in lanes.iter().zip(&output.tracks).zip(digests).enumerate() {
            let source = &movie.tracks[lane.index];
            let name = |what: &str| format!("track{number}.{what}");
            checks.push(same(name("codec_type"), source.kind, track.kind));
            let (before, after) = (movie.timeline(lane.index, both), output.timeline(number, both));
            let near = |a: i128, b: i128, more: i128| (a - b).abs() <= both.ticks(2, TICKS) + more;
            if matches!(source.kind, "video" | "audio") {
                let entry = track.samples.entries().from(0).next().unwrap_or(0) as usize;
                let (stated, read) = (movie.describe(lane.index, lane.entry)?, output.describe(number, entry)?);
                let codec = if lacks_layer(&stated.codec, track) { &read.codec } else { &stated.codec };
                checks.push(same(name("codec_name"), codec, &read.codec));
                let describe = |coded: Option<&Coded>| coded.map_or("none".to_string(), |coded| {
                    let private: String = coded.private.iter().map(|byte| format!("{byte:02x}")).collect();
                    format!("{} {:?} {private}", coded.codec, coded.depth)
                });
                checks.push(same(name("decoder"), describe(Some(&lane.coded)), describe(coded(&output, number, entry)?.as_ref())));
                let size = |d: &crate::sample_entry::Description| match source.kind {
                    "video" => format!("{:?} x {:?}", d.width, d.height),
                    _ => format!("{:?} Hz, {:?} channels", d.sample_rate, d.channels),
                };
                checks.push(same(name("format"), size(&stated), size(&read)));
                checks.push(same(name("samples"), lane.samples, track.samples.count()));
                let mut digest = Digest::new();
                read_samples(&output, &mut track.samples.places(0..track.samples.count()), track.samples.count(), &mut digest, None, |_| Ok(()))?;
                checks.push(same(name("payload_digest"), written, digest.finish()));
            }
            let what = name("presentation");
            let presentation = match source.kind {
                "video" => {
                    // Size, shape, colours and orientation, as they would be written again.
                    let described = |movie: &Movie, index: usize, entry: usize| -> R<String> {
                        let element = pictures(movie, index, entry, *format, true, &mut Vec::new())?;
                        Ok(element.iter().map(|byte| format!("{byte:02x}")).collect())
                    };
                    let entry = track.samples.entries().from(0).next().unwrap_or(0) as usize;
                    checks.push(same(name("pictures"), described(movie, lane.index, lane.entry)?, described(&output, number, entry)?));
                    let syncs = |track: &Track| track.samples.syncs().from(0).collect::<Vec<bool>>();
                    checks.push(alike(name("key_frames"), &syncs(source), &syncs(track), |a, b| a == b));
                    let [a, b] = [&before, &after].map(|line| merged(line.shown()));
                    // How long the last one is shown is only known if the movie states it.
                    let last = a.last().copied();
                    alike(what, &a, &b, |a, b| {
                        a.sample == b.sample && near(a.start, b.start, 0) && (Some(*a) != last || a.start == a.end || near(a.end, b.end, 0))
                    })
                }
                "audio" if lane.is_uncompressed(source) => {
                    let sample = both.ticks(1, source.timescale);
                    let mut first = 0;
                    let a: Vec<Stretch> = stretches(&before, source.timescale)
                        .into_iter()
                        .map(|stretch| {
                            first += stretch.count;
                            Stretch { first: first - stretch.count, ..stretch }
                        })
                        .collect();
                    let b = stretches(&after, track.timescale);
                    alike(what, &a, &b, |a, b| (a.first, a.count) == (b.first, b.count) && near(a.start, b.start, sample) && near(a.end, b.end, sample + both.ticks(1, TICKS)))
                }
                "audio" => {
                    // Only the times of packets of Vorbis tell how long these are.
                    let (mut a, b) = (heard(source, &before, &lane.lengths), heard(track, &after, &Lengths::default()));
                    // A movie can state that a frame lasts longer than it has sound.
                    let goes_on: Vec<bool> = (0..a.len()).map(|number| follows(&a[number], a.get(number + 1))).collect();
                    for heard in &mut a {
                        if let Some(length) = lane.lengths.of(heard.sample, both) {
                            heard.end = heard.end.min(heard.begins + length);
                        }
                    }
                    // The rounding of times can swallow what is not longer than it.
                    let is_found = |heard: &Heard| heard.end - heard.start > both.ticks(3, TICKS) || b.binary_search_by_key(&heard.sample, |heard| heard.sample).is_ok();
                    let a: Vec<(Heard, bool)> = a.into_iter().zip(goes_on).filter(|(heard, _)| is_found(heard)).collect();
                    let sample = both.ticks(1, track.timescale) + both.ticks(1, source.timescale);
                    let length = |heard: &Heard| both.ticks(track.samples.durations().from(heard.sample).next().unwrap_or(0) as i64, track.timescale);
                    let more = if lane.coded.codec == "A_VORBIS" { b.first().map_or(0, length) / 2 + sample } else { sample + both.ticks(1, TICKS) };
                    alike(what, &a, &b, |(a, goes_on), b| {
                        // The start of the next frame ends this one.
                        let rounded = if *goes_on { both.ticks(3, TICKS) } else { 0 };
                        a.sample == b.sample && near(a.start, b.start, more) && near(a.end, b.end, more + rounded)
                            && (a.start - a.begins - b.start + b.begins).abs() <= sample
                    })
                }
                _ => {
                    let texts = |movie: &Movie, index: usize, line: &Timeline| -> R<Vec<(Shown, subtitles::Shown)>> {
                        let mut all = Vec::new();
                        for shown in merged(line.shown()) {
                            let text = subtitle(movie, index, shown.sample)?.map(|text| text.shown);
                            all.extend(text.filter(|text| !text.text.trim().is_empty()).map(|text| (shown, text)));
                        }
                        Ok(all)
                    };
                    let (a, b) = (texts(movie, lane.index, &before)?, texts(&output, number, &after)?);
                    alike(what, &a, &b, |a, b| a.1 == b.1 && near(a.0.start, b.0.start, 0) && near(a.0.end, b.0.end, 0))
                }
            };
            checks.push(presentation);
            let facts = |movie: &Movie, track: &Track, index: usize| {
                let (code, tag) = language(movie, track);
                // If there is a tag, the older code follows from it.
                let language = tag.filter(|_| *format == Format::Matroska).unwrap_or(code);
                format!("{language}, \"{}\"", track_name(movie, track)) + if track.kind == "video" && !is_enabled(movie, index) { ", disabled" } else { "" }
            };
            checks.push(same(name("facts"), facts(movie, source, lane.index), facts(&output, track, number)));
            streams.push(Stream { codec: track.codec.clone(), kind: track.kind, samples: lane.samples, duration: lane.duration });
        }
        let mut ignored = Vec::new();
        let found = self::chapters(&output, self.clock, &mut ignored)?;
        if output.foreign.as_ref().is_some_and(|foreign| foreign.left_out.iter().any(|path| path == "Chapters")) {
            // A movie in memory has no place for more than 255.
            ignored.push("Chapters".to_string());
        }
        if ignored.is_empty() {
            let shortened = |title: &str| String::from_utf8_lossy(&title.as_bytes()[..title.len().min(252)]).chars().take(60).collect::<String>();
            checks.push(alike("chapters".to_string(), chapters, &found, |a, b| a.0.abs_diff(b.0) <= 100 && shortened(&a.1) == shortened(&b.1)));
        }
        let found = leave_out(&output, [], &mut Vec::new());
        checks.push(same("title".to_string(), title.as_deref().unwrap_or_default(), found.unwrap_or_default()));
        Ok((streams, passed(checks)?))
    }
}

/// A sample that is shown in several parts without a pause counts once.
fn merged(shown: impl Iterator<Item = Shown>) -> Vec<Shown> {
    let mut all: Vec<Shown> = Vec::new();
    for shown in shown {
        match all.last_mut() {
            Some(last) if last.sample == shown.sample && last.end == shown.start => last.end = shown.end,
            _ => all.push(shown),
        }
    }
    all
}


#[cfg(test)]
#[path = "matroska_tests.rs"]
mod tests;
