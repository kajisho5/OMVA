//! Matroska and WebM files (RFC 9559, and EBML, RFC 8794): their tracks, when each
//! frame is played, and the movie that they are for the other components. The
//! rules are those of docs/matroska-spec.md.

use crate::input::{Input, Source};
use crate::movie::{Sample, Samples};
use crate::mux::foreign::{self, Facts, Foreign, ForeignTrack, Played};
use crate::mux::new_entries::{self, PictureFacts};
use crate::sample_entry::{aac_frames, bits, AAC_RATES};
use crate::subtitles::{self, Changes, Look};
use crate::{adpcm_file, chapters, corrupt, mpeg_audio, unsupported, R};
use std::collections::BTreeMap;
use std::ops::Range;

const SECOND: i64 = 1_000_000_000;
/// An element that describes the file is not longer than this.
const LONGEST: u64 = 1 << 28;

// The numbers of elements.
const EBML: u32 = 0x1A45_DFA3;
const SEGMENT: u32 = 0x1853_8067;
const CLUSTER: u32 = 0x1F43_B675;
const TRACKS: u32 = 0x1654_AE6B;
const INFO: u32 = 0x1549_A966;
const CHAPTERS: u32 = 0x1043_A770;
const ATTACHMENTS: u32 = 0x1941_A469;
const TAGS: u32 = 0x1254_C367;
/// The other elements that a segment contains: `SeekHead` and `Cues`.
const INDEXES: [u32; 2] = [0x114D_9B74, 0x1C53_BB6B];

fn invalid(message: impl AsRef<str>) -> crate::PErr {
    corrupt("invalid_header", message.as_ref())
}

fn cut_off() -> crate::PErr {
    corrupt("truncated", "the file ends inside an element")
}

fn not_supported(message: &str) -> crate::PErr {
    unsupported("unsupported_combination", message)
}

// ===================== EBML =====================

/// A number with a variable length at the start of `d`: its value, how many bytes
/// it has, and whether all bits of the value are set.
fn number(d: &[u8]) -> Option<(u64, usize, bool)> {
    let length = d.first()?.leading_zeros() as usize + 1;
    let bytes = d.get(..length).filter(|_| length <= 8)?;
    let value = bytes.iter().fold(0u64, |value, &byte| value << 8 | byte as u64) & ((1 << (7 * length)) - 1);
    Some((value, length, value == (1 << (7 * length)) - 1))
}

#[derive(Debug, Clone, Copy)]
struct Element {
    id: u32,
    body: u64,
    /// `None` if it lasts until something begins that it cannot contain.
    end: Option<u64>,
}

fn header(d: &[u8], at: u64) -> R<Element> {
    let length = d.first().map_or(1, |byte| byte.leading_zeros() as usize + 1);
    if length > 4 {
        return Err(invalid(format!("at the position {at} there is no element")));
    }
    let id = d.get(..length).ok_or_else(cut_off)?.iter().fold(0, |id, &byte| id << 8 | byte as u32);
    if d[length..].first() == Some(&0) {
        return Err(invalid(format!("the element at the position {at} states no length")));
    }
    let (size, more, is_open) = number(&d[length..]).ok_or_else(cut_off)?;
    let body = at + (length + more) as u64;
    Ok(Element { id, body, end: (!is_open).then_some(body + size) })
}

/// The elements in `d`, which are read as a whole.
fn children(d: &[u8]) -> R<Vec<(u32, &[u8])>> {
    let (mut found, mut at) = (Vec::new(), 0);
    while at < d.len() {
        let element = header(&d[at..], 0)?;
        let end = element.end.ok_or_else(|| invalid("an element states no length"))?;
        let content = d[at..].get(element.body as usize..end as usize).ok_or_else(|| invalid("an element is longer than the one around it"))?;
        found.push((element.id, content));
        at += end as usize;
    }
    Ok(found)
}

/// Whether the content of an element matches the checksum at its start, if it has
/// one (RFC 8794, §11.3.1).
fn is_intact(d: &[u8]) -> bool {
    let Some((stated, rest)) = d.strip_prefix(&[0xBF, 0x84]).and_then(|d| d.split_first_chunk()) else { return true };
    let step = |crc: u32, _| crc >> 1 ^ if crc & 1 == 1 { 0xEDB8_8320 } else { 0 };
    !rest.iter().fold(!0, |crc, &byte| (0..8).fold(crc ^ byte as u32, step)) == u32::from_le_bytes(*stated)
}

fn unsigned(d: &[u8]) -> R<u64> {
    if d.len() > 8 {
        return Err(invalid("a number has more than 8 bytes"));
    }
    Ok(d.iter().fold(0, |value, &byte| value << 8 | byte as u64))
}

fn signed(d: &[u8]) -> R<i64> {
    let free = 64 - 8 * d.len().min(8) as u32;
    Ok(if d.is_empty() { 0 } else { (unsigned(d)? << free) as i64 >> free })
}

fn float(d: &[u8]) -> R<f64> {
    let value = match d.len() {
        0 => 0.0,
        4 => f32::from_bits(unsigned(d)? as u32) as f64,
        8 => f64::from_bits(unsigned(d)?),
        _ => return Err(invalid("a number with a fraction has neither 4 nor 8 bytes")),
    };
    if value.is_finite() { Ok(value) } else { Err(invalid("a number is not finite")) }
}

fn string(d: &[u8]) -> String {
    let end = d.iter().position(|&byte| byte == 0).unwrap_or(d.len());
    String::from_utf8_lossy(&d[..end]).into_owned()
}

/// Reads the headers of elements without a request to the system for each one.
struct Window<'a> {
    input: &'a Input,
    at: u64,
    bytes: Vec<u8>,
}

impl Window<'_> {
    /// The bytes from `at` on: at least `least`, unless the file ends before.
    fn get(&mut self, at: u64, least: usize) -> R<&[u8]> {
        let end = (at + least as u64).min(self.input.length());
        if at < self.at || end > self.at + self.bytes.len() as u64 {
            // The data of large frames is skipped, so a little is enough there.
            let follows = at >= self.at && at <= self.at + self.bytes.len() as u64;
            let most = if follows { (2 * self.bytes.len()).clamp(1 << 12, 1 << 18) } else { 1 << 12 };
            self.bytes = self.input.bytes(at, most.max(least))?;
            self.at = at;
        }
        Ok(&self.bytes[(at - self.at) as usize..])
    }
}

// ===================== The description of the file =====================

#[derive(Default)]
struct Segment {
    /// The length of a tick, in nanoseconds.
    scale: u64,
    duration: Option<f64>,
    title: Option<String>,
    /// Nanoseconds since the start of 2001.
    date: Option<i64>,
}

fn read_info(d: &[u8]) -> R<Segment> {
    let mut segment = Segment { scale: 1_000_000, ..Segment::default() };
    for (id, d) in children(d)? {
        match id {
            0x2A_D7B1 => segment.scale = unsigned(d)?,
            0x4489 => segment.duration = Some(float(d)?).filter(|&duration| duration > 0.0),
            0x7BA9 => segment.title = Some(string(d)).filter(|title| !title.is_empty()),
            0x4461 => segment.date = Some(signed(d)?),
            _ => {}
        }
    }
    if segment.scale == 0 || segment.scale > SECOND as u64 {
        return Err(invalid(format!("a tick of {} ns", segment.scale)));
    }
    Ok(segment)
}

/// How many samples a frame of sound has.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Length {
    Fixed(u32),
    /// As many as there are groups of this number of bytes.
    Bytes(u32),
    Opus,
    Flac,
    Mpeg,
    Eac3,
    /// As many as this, unless the frame states another number.
    Alac(u32),
    /// As many as in all blocks of so many bytes, of which the header has the second number of
    /// bytes and the third one of samples, and the rest 4 bits for each of the channels.
    Blocks([u32; 4]),
    /// Only the times of the frames tell.
    Unknown,
}

#[derive(Default)]
struct Entry {
    number: u64,
    kind: u64,
    codec: String,
    private: Vec<u8>,
    name: String,
    language: String,
    language_tag: Option<String>,
    is_enabled: bool,
    is_default: bool,
    is_forced: bool,
    /// The time from one frame to the next one, in nanoseconds.
    period: Option<u64>,
    scale: f64,
    delay: u64,
    preroll: u64,
    is_encrypted: bool,
    /// Bytes that are missing at the start of each frame.
    prefix: Vec<u8>,
    is_compressed: bool,
    picture: PictureFacts,
    display: Option<(u64, u64, u64)>,
    roll: f64,
    rate: f64,
    output_rate: Option<f64>,
    channels: u64,
    depth: u64,
    /// What the movie cannot state.
    left_out: Vec<String>,
}

/// Elements of a track that say nothing about what it plays: numbers that tell tracks
/// apart, hints for the memory of players, where to get a decoder, and the fonts among
/// the attachments, which are reported themselves.
const ABOUT_TRACKS: [u32; 13] =
    [0x73C5, 0x9C, 0x6DE7, 0x6DF8, 0x23_4E7A, 0x55EE, 0x25_8688, 0x7446, 0x3A_9697, 0x3B_4040, 0x26_B240, 0xAA, 0x6FAB];

fn read_track(d: &[u8]) -> R<Entry> {
    let mut entry = Entry {
        language: "eng".to_string(),
        is_enabled: true,
        is_default: true,
        scale: 1.0,
        rate: 8000.0,
        channels: 1,
        ..Entry::default()
    };
    for (id, d) in children(d)? {
        match id {
            0xD7 => entry.number = unsigned(d)?,
            0x83 => entry.kind = unsigned(d)?,
            0x86 => entry.codec = string(d),
            0x63A2 => entry.private = d.to_vec(),
            0x536E => entry.name = string(d),
            0x22_B59C => entry.language = string(d),
            0x22_B59D => entry.language_tag = Some(string(d)),
            0xB9 => entry.is_enabled = unsigned(d)? == 1,
            0x88 => entry.is_default = unsigned(d)? == 1,
            0x55AA => entry.is_forced = unsigned(d)? == 1,
            0x23_E383 => entry.period = Some(unsigned(d)?).filter(|&period| period > 0 && period <= 3600 * SECOND as u64),
            0x23_314F => entry.scale = float(d)?,
            0x56AA => entry.delay = unsigned(d)?,
            0x56BB => entry.preroll = unsigned(d)?,
            0x6D80 => read_encodings(d, &mut entry)?,
            0xE0 => read_picture(d, &mut entry)?,
            0xE1 => {
                for (id, d) in children(d)? {
                    match id {
                        0xB5 => entry.rate = float(d)?,
                        0x78B5 => entry.output_rate = Some(float(d)?),
                        0x9F => entry.channels = unsigned(d)?,
                        0x6264 => entry.depth = unsigned(d)?,
                        0x52F1 if unsigned(d)? == 0 => {}
                        0x52F1 => entry.left_out.push("Audio/Emphasis".to_string()),
                        0xBF | 0xEC => {}
                        other => entry.left_out.push(format!("Audio/{other:X}")),
                    }
                }
            }
            0x41E4 => {
                let (mut kind, mut content) = (0, &[][..]);
                for (id, d) in children(d)? {
                    match id {
                        0x41E7 => kind = unsigned(d)?,
                        0x41ED => content = d,
                        _ => {}
                    }
                }
                // The configuration of Dolby Vision is a box of MP4.
                let typ = (kind as u32).to_be_bytes();
                match &typ {
                    b"dvcC" | b"dvvC" | b"dvwC" => entry.picture.boxes.extend(boxed(&typ, content)),
                    _ => entry.left_out.push("BlockAdditionMapping".to_string()),
                }
            }
            0xE2 => entry.left_out.push("TrackOperation".to_string()),
            0x55AB..=0x55AF => {
                let names = ["HearingImpaired", "VisualImpaired", "TextDescriptions", "Original", "Commentary"];
                if unsigned(d)? == 1 {
                    entry.left_out.push(format!("Flag{}", names[(id - 0x55AB) as usize]));
                }
            }
            0xBF | 0xEC => {}
            id if ABOUT_TRACKS.contains(&id) => {}
            other => entry.left_out.push(format!("{other:X}")),
        }
    }
    if entry.number == 0 || entry.kind == 0 || entry.codec.is_empty() {
        return Err(invalid("a track has no number, no type or no codec"));
    }
    if !(entry.scale > 0.0 && entry.scale <= 1e6) || entry.delay > 3600 * SECOND as u64 {
        return Err(invalid(format!("the track {} has impossible times", entry.number)));
    }
    Ok(entry)
}

fn boxed(typ: &[u8; 4], content: &[u8]) -> Vec<u8> {
    [&(content.len() as u32 + 8).to_be_bytes(), &typ[..], content].concat()
}

fn read_encodings(d: &[u8], entry: &mut Entry) -> R<()> {
    for (_, d) in children(d)?.into_iter().filter(|child| child.0 == 0x6240) {
        let (mut scope, mut kind, mut algorithm, mut settings) = (1, 0, 0, &[][..]);
        for (id, d) in children(d)? {
            match id {
                0x5032 => scope = unsigned(d)?,
                0x5033 => kind = unsigned(d)?,
                0x5034 => {
                    for (id, d) in children(d)? {
                        match id {
                            0x4254 => algorithm = unsigned(d)?,
                            0x4255 => settings = d,
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        if kind == 1 {
            entry.is_encrypted = true;
        } else if algorithm == 3 && scope == 1 {
            entry.prefix.splice(0..0, settings.iter().copied());
        } else {
            entry.is_compressed = true;
        }
    }
    Ok(())
}

fn read_picture(d: &[u8], entry: &mut Entry) -> R<()> {
    let size = |d: &[u8]| Ok(u16::try_from(unsigned(d)?).unwrap_or(0));
    let side = |d: &[u8]| Ok(unsigned(d)?.min(1 << 20) as u32);
    let (mut shown, mut unit, mut stereo, mut fields) = ((None, None), 0, 0, (0, 2));
    let mut projection = None;
    for (id, d) in children(d)? {
        let picture = &mut entry.picture;
        match id {
            0xB0 => picture.width = size(d)?,
            0xBA => picture.height = size(d)?,
            0x54CC => picture.cropped[0] = side(d)?,
            0x54BB => picture.cropped[1] = side(d)?,
            0x54DD => picture.cropped[2] = side(d)?,
            0x54AA => picture.cropped[3] = side(d)?,
            0x54B0 => shown.0 = Some(unsigned(d)?),
            0x54BA => shown.1 = Some(unsigned(d)?),
            0x54B2 => unit = unsigned(d)?,
            0x53B8 => stereo = unsigned(d)?,
            0x53C0 if unsigned(d)? == 1 => entry.left_out.push("Video/AlphaMode".to_string()),
            0x55B0 => read_color(d, picture)?,
            0x7670 => projection = Some(d),
            0x9A => fields.0 = unsigned(d)?,
            0x9D => fields.1 = unsigned(d)?,
            0x2E_B524 => picture.boxes.extend(boxed(b"mkvf", d)),
            // Older ways to state what is stated above.
            0x53C0 | 0x54B3 | 0x53B9 | 0x2F_B523 | 0x23_83E3 | 0xBF | 0xEC => {}
            other => entry.left_out.push(format!("Video/{other:X}")),
        }
    }
    let picture = &mut entry.picture;
    match fields {
        (1, order @ (1 | 6 | 9 | 14)) => picture.boxes.extend(boxed(b"fiel", &[2, order as u8])),
        // Which field comes first is not known.
        (1, _) => entry.left_out.push("Video/FlagInterlaced".to_string()),
        (2, _) => picture.boxes.extend(boxed(b"fiel", &[1, 0])),
        _ => {}
    }
    let [left, top, right, bottom] = picture.cropped.map(u64::from);
    let (width, height) = (picture.width as u64, picture.height as u64);
    if width == 0 || height == 0 || left + right >= width || top + bottom >= height {
        return Err(invalid(format!("the track {} states an impossible size of its pictures", entry.number)));
    }
    let (width, height) = (width - left - right, height - top - bottom);
    let (across, down) = (shown.0.unwrap_or(width), shown.1.unwrap_or(height));
    // In the unit 4, nothing is known.
    if across > 0 && down > 0 && unit != 4 {
        let (a, b) = (across as u128 * height as u128, down as u128 * width as u128);
        let common = greatest_common(a, b);
        if let (Ok(a), Ok(b), true) = (u32::try_from(a / common), u32::try_from(b / common), a != b) {
            picture.pixel = Some((a, b));
        }
        entry.display = Some((across, down, unit));
    }
    match stereo {
        0 => {}
        // Left and right eye beside each other, or one above the other.
        1 | 3 => picture.boxes.extend(boxed(b"st3d", &[0, 0, 0, 0, if stereo == 1 { 2 } else { 1 }])),
        _ => entry.left_out.push("Video/StereoMode".to_string()),
    }
    if let Some(d) = projection {
        let (mut kind, mut private, mut pose) = (0, &[][..], [0.0; 3]);
        for (id, d) in children(d)? {
            match id {
                0x7671 => kind = unsigned(d)?,
                0x7672 => private = d,
                0x7673..=0x7675 => pose[(id - 0x7673) as usize] = float(d)?,
                _ => {}
            }
        }
        let typ = match kind {
            0 => None,
            1 => Some(b"equi"),
            2 => Some(b"cbmp"),
            3 => Some(b"mshp"),
            _ => return Err(not_supported("the pictures have an unknown projection")),
        };
        if let Some(typ) = typ {
            let angles = pose.map(|angle| ((angle * 65536.0) as i32).to_be_bytes()).concat();
            let prhd = boxed(b"prhd", &[&[0; 4], &angles[..]].concat());
            let proj = boxed(b"proj", &[prhd, boxed(typ, private)].concat());
            picture.boxes.extend(boxed(b"sv3d", &[boxed(b"svhd", &[0; 5]), proj].concat()));
        } else if pose[0] == 0.0 && pose[1] == 0.0 {
            entry.roll = pose[2];
        } else {
            entry.left_out.push("Video/Projection".to_string());
        }
    }
    Ok(())
}

pub(crate) fn greatest_common(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a.max(1)
}

fn read_color(d: &[u8], picture: &mut PictureFacts) -> R<()> {
    let small = |d: &[u8]| Ok(unsigned(d)?.min(u16::MAX as u64) as u16);
    let (mut numbers, mut range, mut light) = ([2u16; 3], 0, [0u16; 2]);
    for (id, d) in children(d)? {
        match id {
            0x55BB => numbers[0] = small(d)?,
            0x55BA => numbers[1] = small(d)?,
            0x55B1 => numbers[2] = small(d)?,
            0x55B9 => range = unsigned(d)?,
            0x55BC => light[0] = small(d)?,
            0x55BD => light[1] = small(d)?,
            0x55D0 => {
                let mut values = [None; 10];
                for (id, d) in children(d)? {
                    if let Some(value) = (id as usize).checked_sub(0x55D1).and_then(|index| values.get_mut(index)) {
                        *value = Some(float(d)?);
                    }
                }
                if let [Some(rx), Some(ry), Some(gx), Some(gy), Some(bx), Some(by), Some(wx), Some(wy), Some(most), Some(least)] = values {
                    let place = |value: f64| ((value * 50_000.0).round() as u16).to_be_bytes();
                    let light = |value: f64| ((value * 10_000.0).round() as u32).to_be_bytes();
                    let places = [gx, gy, bx, by, rx, ry, wx, wy].map(place).concat();
                    picture.mastering = [&places[..], &light(most), &light(least)].concat().try_into().ok();
                }
            }
            _ => {}
        }
    }
    if numbers != [2; 3] || range == 2 {
        picture.color = Some((numbers[0], numbers[1], numbers[2], range == 2));
    }
    picture.light = Some(light).filter(|light| *light != [0; 2]);
    Ok(())
}

// ===================== Codecs =====================

/// The names of the codecs that have no sample entry here.
pub fn codec_name(codec: &[u8]) -> String {
    let codec = String::from_utf8_lossy(codec);
    let name = match &*codec {
        "S_TEXT/ASS" | "S_ASS" => "ass",
        "S_TEXT/SSA" | "S_SSA" => "ssa",
        "S_HDMV/PGS" => "hdmv_pgs_subtitle",
        "S_HDMV/TEXTST" => "hdmv_text_subtitle",
        "S_VOBSUB" => "dvd_subtitle",
        "S_DVBSUB" => "dvb_subtitle",
        "S_TEXT/UTF8" | "S_TEXT/ASCII" => "subrip",
        "V_THEORA" => "theora",
        "GIF" => "gif",
        "Y4M" => "rawvideo",
        "H261" => "h261",
        "APNG" => "apng",
        "WEBP" => "webp",
        "V_UNCOMPRESSED" => "rawvideo",
        "A_TTA1" => "tta",
        "A_WAVPACK4" => "wavpack",
        "A_TRUEHD" => "truehd",
        "A_MLP" => "mlp",
        codec if codec.starts_with("A_DTS") => "dts",
        codec => return codec.to_lowercase(),
    };
    name.to_string()
}

/// How the track is described in the movie.
struct Described {
    entry: Vec<u8>,
    /// For sound: samples per second, and how many each frame has.
    rate: u32,
    length: Length,
    /// Bytes of MP4 in front of each frame.
    frames_have_header: bool,
}

/// The start of a frame as the encoder would have written it, for a track that has no
/// frame. Only what the track states is in it: the rate and the number of channels.
fn stand_in(entry: &Entry) -> Vec<u8> {
    let index = |rates: [f64; 3]| rates.iter().position(|&rate| rate == entry.rate.round()).unwrap_or(0) as u8;
    // Which channels there are, and behind them the levels for mixing and a low one.
    let (mode, low) = match entry.channels {
        channels @ 1..=3 => (channels as u8, 0),
        4 => (6, 0),
        5 => (7, 0),
        _ => (7, 1),
    };
    let skipped = [0, 0, 2, 2, 2, 4, 2, 4][mode as usize];
    match entry.codec.as_str() {
        "A_AC3" => vec![0x0B, 0x77, 0, 0, index([48e3, 44.1e3, 32e3]) << 6 | 30, 8 << 3, mode << 5 | low << (4 - skipped)],
        "A_EAC3" => vec![0x0B, 0x77, 0, 0xFF, index([48e3, 44.1e3, 32e3]) << 6 | 3 << 4 | mode << 1 | low, 16 << 3, 0, 0],
        codec if codec.starts_with("A_MPEG/L") => {
            let layer = 4 - codec.as_bytes().last().map_or(3, |digit| digit.wrapping_sub(b'0') & 3);
            let (version, rate) = match entry.rate.round() {
                rate if rate >= 32e3 => (3, index([44.1e3, 48e3, 32e3])),
                rate if rate >= 16e3 => (2, index([22.05e3, 24e3, 16e3])),
                _ => (0, index([11.025e3, 12e3, 8e3])),
            };
            vec![0xFF, 0xE1 | version << 3 | layer << 1, 8 << 4 | rate << 2, if entry.channels == 1 { 0xC0 } else { 0 }]
        }
        _ => Vec::new(),
    }
}

/// `first` is the first frame of the track, or its start. It is empty if there is none.
fn describe(entry: &Entry, first: &[u8]) -> R<Described> {
    let stand_in = if first.is_empty() { stand_in(entry) } else { Vec::new() };
    let first = if first.is_empty() { &stand_in[..] } else { first };
    // What is no number becomes 0 here.
    let rate = (entry.rate.round().clamp(1.0, u32::MAX as f64) as u32).max(1);
    let channels = entry.channels.min(u16::MAX as u64) as u16;
    let other = || {
        let typ = if entry.is_encrypted { b"enc " } else { b"mkv " };
        // There are samples with other depths, which only this number tells.
        let depth = if entry.codec.starts_with("A_PCM/") { format!("/{}", entry.depth) } else { String::new() };
        let mut codec = boxed(b"mkvc", format!("{}{depth}", entry.codec).as_bytes());
        // Without it, the samples cannot be copied.
        if !entry.is_encrypted && !entry.is_compressed {
            codec.extend(boxed(b"mkvp", &entry.private));
        }
        let entry = match entry.kind {
            1 => new_entries::pictures(typ, &codec, &entry.picture)?,
            2 => new_entries::sound(typ, &codec, rate, channels, entry.depth.min(u16::MAX as u64) as u16)?,
            _ => boxed(typ, &[&[0, 0, 0, 0, 0, 0, 0, 1], &codec[..]].concat()),
        };
        Ok(Described { entry, rate, length: Length::Unknown, frames_have_header: false })
    };
    if entry.is_encrypted || entry.is_compressed {
        return other();
    }
    let private = &entry.private[..];
    let picture = |typ: &[u8; 4], config: &[u8]| {
        let entry = new_entries::pictures(typ, config, &entry.picture)?;
        Ok(Described { entry, rate, length: Length::Unknown, frames_have_header: false })
    };
    let sound = |typ: &[u8; 4], config: &[u8], rate: u32, channels: u16, depth: u16, length: Length| {
        let entry = new_entries::sound(typ, config, rate, channels, depth)?;
        Ok(Described { entry, rate, length, frames_have_header: false })
    };
    let full = |typ: &[u8; 4], content: &[u8]| boxed(typ, &[&[0; 4], content].concat());
    match entry.codec.as_str() {
        "V_MPEG4/ISO/AVC" if private.len() >= 7 => picture(b"avc1", &boxed(b"avcC", private)),
        "V_MPEGH/ISO/HEVC" if private.len() >= 23 => {
            // Whether all parameter sets are here, and none in the samples.
            let is_complete = private[22] > 0 && hevc_arrays(private).is_some_and(|arrays| arrays.iter().all(|first| first & 0x80 != 0));
            picture(if is_complete { b"hvc1" } else { b"hev1" }, &boxed(b"hvcC", private))
        }
        "V_AV1" if private.len() >= 4 => picture(b"av01", &boxed(b"av1C", private)),
        "V_VP9" | "V_VP8" => match vp_config(entry, first) {
            Some(config) => picture(if entry.codec == "V_VP9" { b"vp09" } else { b"vp08" }, &boxed(b"vpcC", &config)),
            None => other(),
        },
        "V_MPEG4/ISO/ASP" | "V_MPEG4/ISO/SP" | "V_MPEG4/ISO/AP" => picture(b"mp4v", &new_entries::esds(0x20, false, private)?),
        "V_MPEG2" => picture(b"mp4v", &new_entries::esds(0x61, false, private)?),
        "V_MPEG1" => picture(b"mp4v", &new_entries::esds(0x6A, false, private)?),
        // Matroska has no name for PNG. The private data of these is the BITMAPINFOHEADER of
        // Windows, which has a code of four characters.
        "V_MS/VFW/FOURCC" if private.get(16..20) == Some(b"MPNG") => picture(b"png ", &[]),
        "V_MS/VFW/FOURCC" if private.get(16..20) == Some(b"MJPG") => picture(b"jpeg", &[]),
        "V_FFV1" | "V_MS/VFW/FOURCC" if entry.codec == "V_FFV1" || private.get(16..20) == Some(b"FFV1") => {
            // Behind the header of Windows, which has 40 bytes.
            let record = if entry.codec == "V_FFV1" { private } else { private.get(40..).unwrap_or_default() };
            picture(b"FFV1", &if record.is_empty() { Vec::new() } else { boxed(b"glbl", record) })
        }
        "V_MJPEG" => picture(b"mp4v", &new_entries::esds(0x6C, false, &[])?),
        "V_PRORES" if matches!(private, b"ap4x" | b"ap4h" | b"apch" | b"apcn" | b"apcs" | b"apco") => {
            let typ = private.try_into().unwrap_or(b"apcn");
            Ok(Described { frames_have_header: true, ..picture(typ, &[])? })
        }
        codec if codec == "A_AAC" || codec.starts_with("A_AAC/") => {
            let config = if codec == "A_AAC" { Some(private.to_vec()) } else { aac_config(entry) };
            match config.as_ref().and_then(|config| Some((config, aac_frames(config)?))) {
                Some((config, (rate, length))) => {
                    sound(b"mp4a", &new_entries::esds(0x40, true, config)?, rate, channels, 16, Length::Fixed(length))
                }
                None => other(),
            }
        }
        "A_MPEG/L3" | "A_MPEG/L2" | "A_MPEG/L1" => match mpeg_audio::Header::read(first) {
            Some(header) => {
                let object = if header.sample_rate < 32_000 { 0x69 } else { 0x6B };
                let esds = new_entries::esds(object, true, &[])?;
                sound(b"mp4a", &esds, header.sample_rate, header.channels as u16, 16, Length::Mpeg)
            }
            None => other(),
        },
        "A_OPUS" => match new_entries::opus(private)? {
            Some(config) => sound(b"Opus", &config, 48_000, channels, 16, Length::Opus),
            None => other(),
        },
        "A_FLAC" => match private.strip_prefix(b"fLaC").filter(|blocks| blocks.len() >= 38 && blocks[0] & 0x7F == 0) {
            Some(blocks) => {
                let depth = (bits(blocks, &mut (32 + 103), 5).unwrap_or(15) + 1) as u16;
                let rate = bits(blocks, &mut (32 + 80), 20).filter(|&rate| rate > 0).unwrap_or(rate);
                sound(b"fLaC", &full(b"dfLa", blocks), rate, channels, depth, Length::Flac)
            }
            None => other(),
        },
        "A_AC3" => match new_entries::ac3(first)? {
            Some(config) => sound(b"ac-3", &config, rate, channels, 16, Length::Fixed(1536)),
            None => other(),
        },
        "A_EAC3" => match new_entries::eac3(first)? {
            Some((config, _, rate)) => sound(b"ec-3", &config, rate, channels, 16, Length::Eac3),
            None => other(),
        },
        "A_ALAC" if private.len() >= 24 => {
            let number = |at: usize| private[at..at + 4].iter().fold(0, |value, &byte| value << 8 | byte as u32);
            let (length, depth, rate) = (number(0), private[5] as u16, Some(number(20)).filter(|&rate| rate > 0).unwrap_or(rate));
            sound(b"alac", &full(b"alac", private), rate, channels, depth, Length::Alac(length))
        }
        "A_PCM/INT/LIT" | "A_PCM/INT/BIG" | "A_PCM/FLOAT/IEEE" => {
            let is_float = entry.codec == "A_PCM/FLOAT/IEEE";
            // In the entries of MP4, samples of 8 bits have a sign. Here they have none.
            if entry.depth == 8 && !is_float && channels > 0 {
                return sound(b"raw ", &[], rate, channels, 8, Length::Bytes(channels as u32));
            }
            let fits = if is_float { matches!(entry.depth, 32 | 64) } else { matches!(entry.depth, 16 | 24 | 32) };
            if !fits || channels == 0 {
                return other();
            }
            let config = full(b"pcmC", &[(entry.codec != "A_PCM/INT/BIG") as u8, entry.depth as u8]);
            let length = Length::Bytes(channels as u32 * entry.depth as u32 / 8);
            sound(if is_float { b"fpcm" } else { b"ipcm" }, &config, rate, channels, entry.depth as u16, length)
        }
        "A_MS/ACM" if let Some(config) = adpcm_file::Config::of_windows(private)? => {
            let length = config.blocks().map_or(Length::Unknown, Length::Blocks);
            let entry = config.entry(&[b'm', b's', private[1], private[0]], private)?;
            Ok(Described { entry, rate: config.rate, length, frames_have_header: false })
        }
        // A-law and µ-law: every point in time is a sample, as in all other formats.
        "A_MS/ACM" if matches!(private, [6 | 7, 0, _, _, _, _, _, _, _, _, _, _, _, _, 8, 0, ..]) && channels > 0 => {
            sound(&[b'm', b's', 0, private[0]], &boxed(b"strf", private), rate, channels, 8, Length::Bytes(channels as u32))
        }
        "A_VORBIS" => sound(b"mp4a", &new_entries::esds(0xDD, true, private)?, rate, channels, 16, Length::Unknown),
        _ => other(),
    }
}

/// The first byte of each array of parameter sets in an
/// HEVCDecoderConfigurationRecord.
fn hevc_arrays(d: &[u8]) -> Option<Vec<u8>> {
    let (&count, mut rest) = d.get(22..)?.split_first()?;
    let mut arrays = Vec::new();
    for _ in 0..count {
        let (&[first, a, b], behind) = rest.split_first_chunk()?;
        arrays.push(first);
        rest = behind;
        for _ in 0..u16::from_be_bytes([a, b]) {
            let (&size, behind) = rest.split_first_chunk()?;
            rest = behind.get(u16::from_be_bytes(size) as usize..)?;
        }
    }
    Some(arrays)
}

/// An AudioSpecificConfig for the codecs whose names say what it would say.
fn aac_config(entry: &Entry) -> Option<Vec<u8>> {
    let mut parts = entry.codec.split('/').skip(2);
    let object = match parts.next()? {
        "MAIN" => 1,
        "LC" => 2,
        "SSR" => 3,
        "LTP" => 4,
        _ => return None,
    };
    let index = |rate: f64| AAC_RATES.iter().position(|&known| known as f64 == rate.round()).map(|index| index as u32);
    let (rate, channels) = (index(entry.rate)?, match entry.channels {
        1..=6 => entry.channels as u32,
        8 => 7,
        _ => return None,
    });
    let content = match parts.next() {
        None => (object << 11 | rate << 7 | channels << 3) << 16,
        Some(_) => 5 << 27 | rate << 23 | channels << 19 | index(entry.output_rate.unwrap_or(2.0 * entry.rate))? << 15 | object << 10,
    };
    let length = if entry.codec.ends_with("/SBR") { 4 } else { 2 };
    Some(content.to_be_bytes()[..length].to_vec())
}

/// The content of `vpcC`: profile, level, depth, and the kind of samples. What the
/// file does not state comes from the first frame.
fn vp_config(entry: &Entry, first: &[u8]) -> Option<Vec<u8>> {
    vp_record(entry.codec == "V_VP9", &entry.private, entry.picture.color, first)
}

pub(crate) fn vp_record(is_vp9: bool, private: &[u8], color: Option<(u16, u16, u16, bool)>, first: &[u8]) -> Option<Vec<u8>> {
    let (mut profile, mut level, mut depth, mut sampling) = (0, None, 8, 1);
    if is_vp9 {
        let at = &mut 0;
        // An inter picture of the profile 0 states nothing.
        let first = if first.is_empty() { &[0x84, 0][..] } else { first };
        let mut take = |count| bits(first, at, count);
        // The marker of a frame.
        (take(2)? == 2).then_some(())?;
        profile = take(1)? | take(1)? << 1;
        if profile == 3 {
            take(1)?;
        }
        // No repetition of another frame, and a key frame.
        if take(1)? == 0 && take(1)? == 0 {
            take(2)?;
            (take(24)? == 0x49_8342).then_some(())?;
            if profile >= 2 {
                depth = if take(1)? == 1 { 12 } else { 10 };
            }
            let space = take(3)?;
            if space != 7 {
                take(1)?;
                if profile & 1 == 1 {
                    // 4:4:4, 4:2:2 or 4:4:0.
                    sampling = match (take(1)?, take(1)?) {
                        (0, 0) => 3,
                        (1, 0) => 2,
                        _ => return None,
                    };
                }
            } else {
                sampling = 3;
            }
        }
        // Numbers, lengths and values of a byte each.
        for field in private.chunks_exact(3).filter(|field| field[1] == 1) {
            match field[0] {
                1 => profile = field[2] as u32,
                2 => level = Some(field[2]),
                3 => depth = field[2] as u32,
                4 => sampling = field[2] as u32,
                _ => {}
            }
        }
    }
    let (primaries, transfer, matrix, is_full) = color.unwrap_or((2, 2, 2, false));
    let kinds = (depth << 4 | sampling << 1) as u8 | is_full as u8;
    let level = level.unwrap_or(0);
    Some(vec![1, 0, 0, 0, profile as u8, level, kinds, primaries as u8, transfer as u8, matrix as u8, 0, 0])
}

/// How many samples a packet of Opus has, 48000 a second (RFC 6716, §3.1).
pub(crate) fn opus_samples(d: &[u8]) -> Option<u32> {
    let &first = d.first()?;
    let number = (first >> 3) as u32;
    let samples = match number {
        0..=11 => [480, 960, 1920, 2880][number as usize % 4],
        12..=15 => [480, 960][number as usize % 2],
        _ => 120 << (number % 4),
    };
    Some(samples * match first & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => (d.get(1)? & 0x3F) as u32,
    })
}

/// How many samples a frame of FLAC has (RFC 9639, §9.1).
pub(crate) fn flac_samples(d: &[u8]) -> Option<u32> {
    (d.first() == Some(&0xFF) && d.get(1)? & 0xFC == 0xF8).then_some(())?;
    let code = d.get(2)? >> 4;
    // The number of the frame, coded like a character of UTF-8.
    let behind = 4 + match d.get(4)?.leading_ones() as usize {
        0 => 1,
        count => count,
    };
    Some(match code {
        1 => 192,
        2..=5 => 576 << (code - 2),
        6 => *d.get(behind)? as u32 + 1,
        7 => u16::from_be_bytes([*d.get(behind)?, *d.get(behind + 1)?]) as u32 + 1,
        8..=15 => 256 << (code - 8),
        _ => return None,
    })
}

/// How many samples the frame of sound that begins with `d` has, and how many samples a
/// second has. `None` if the frames of this codec do not tell. `rate` is what the track
/// states.
pub(crate) fn frame_length(codec: &str, private: &[u8], rate: u32, d: &[u8], size: u32) -> Option<(u32, u32)> {
    let (length, rate) = match codec {
        "A_AAC" => aac_frames(private).map(|(rate, length)| (Length::Fixed(length), rate))?,
        "A_MPEG/L1" | "A_MPEG/L2" | "A_MPEG/L3" => (Length::Mpeg, mpeg_audio::Header::read(d)?.sample_rate),
        "A_OPUS" => (Length::Opus, 48_000),
        "A_FLAC" => (Length::Flac, rate),
        "A_AC3" => (Length::Fixed(1536), rate),
        "A_EAC3" => (Length::Eac3, rate),
        "A_ALAC" => (Length::Alac(u32::from_be_bytes(*private.first_chunk()?)), rate),
        "A_MS/ACM" => {
            let config = adpcm_file::Config::of_windows(private).ok()??;
            (Length::Blocks(config.blocks()?), config.rate)
        }
        _ => return None,
    };
    length.of(d, size).filter(|&length| length > 0).map(|length| (length, rate))
}

/// Whether the frame of sound that begins with `d` has to tell how long it is, and does
/// not. The reader refuses such a file.
pub(crate) fn lacks_length(codec: &str, d: &[u8], size: u32) -> bool {
    let length = match codec {
        "A_MPEG/L1" | "A_MPEG/L2" | "A_MPEG/L3" => Length::Mpeg,
        "A_OPUS" => Length::Opus,
        "A_FLAC" => Length::Flac,
        "A_EAC3" => Length::Eac3,
        _ => return false,
    };
    length.of(d, size).is_none()
}

impl Length {
    /// Of the frame that begins with `d` and has `size` bytes.
    fn of(self, d: &[u8], size: u32) -> Option<u32> {
        match self {
            Length::Fixed(length) => Some(length),
            Length::Blocks([block, header, first, channels]) => {
                let samples = |bytes: u32| bytes.checked_sub(header).map(|rest| first + rest * 2 / channels);
                let (whole, last) = (size / block, size % block);
                let last = if last == 0 { 0 } else { samples(last)? };
                whole.checked_mul(samples(block)?)?.checked_add(last)
            }
            Length::Bytes(bytes) => (size % bytes == 0).then(|| size / bytes),
            Length::Opus => opus_samples(d),
            Length::Flac => flac_samples(d),
            Length::Mpeg => mpeg_audio::Header::read(d).map(|header| header.samples()),
            Length::Eac3 => {
                let rest = d.get(4)?;
                Some(if rest >> 6 == 3 { 1536 } else { [1, 2, 3, 6][(rest >> 4 & 3) as usize] * 256 })
            }
            Length::Alac(length) => {
                // Behind the kind of the element, its number and unused bits, a bit tells
                // whether the number of samples follows.
                let states = bits(d, &mut 19, 1)? == 1;
                Some(if states { bits(d, &mut 23, 32)?.min(length) } else { length })
            }
            Length::Unknown => Some(0),
        }
    }
}

// ===================== Clusters =====================

/// A frame as the file states it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Frame {
    pub offset: u64,
    pub size: u32,
    /// When it is shown or heard, in nanoseconds.
    pub time: i64,
    /// Whether the file states this time. It does for the first frame of a block.
    pub is_timed: bool,
    /// Of sound: how many samples it has. 0 if only the times tell.
    pub samples: u32,
    /// For how long it is shown, if its block states that.
    pub duration: Option<i64>,
    /// How much of its end is not played, or as a negative number, of its start.
    pub discarded: i64,
    pub is_sync: bool,
}

struct Track {
    entry: Entry,
    length: Length,
    described: Option<Described>,
    frames: Vec<Frame>,
}

struct Reader<'a> {
    window: Window<'a>,
    scale: u64,
    tracks: Vec<Track>,
    /// The position of each number in `tracks`.
    numbers: BTreeMap<u64, usize>,
    left_out: BTreeMap<String, usize>,
}

/// What a block states around its frames.
#[derive(Default)]
struct Around {
    duration: Option<u64>,
    discarded: i64,
    is_sync: bool,
}

impl Reader<'_> {
    fn leave_out(&mut self, path: impl Into<String>) {
        *self.left_out.entry(path.into()).or_default() += 1;
    }

    /// Read the frames of the block whose content is `range`, in a cluster that
    /// begins at `time`.
    fn block(&mut self, range: Range<u64>, time: u64, around: Around, is_simple: bool) -> R<()> {
        let damaged = || corrupt("invalid_bitstream", "a block is shorter than what it states");
        let whole = (range.end - range.start) as usize;
        let d = self.window.get(range.start, whole.min(64))?;
        let (number, length, _) = number(d).ok_or_else(damaged)?;
        let Some(&index) = self.numbers.get(&number) else {
            return Err(corrupt("invalid_bitstream", &format!("a block belongs to the track {number}, which does not exist")));
        };
        let &[a, b, flags, ..] = d.get(length..).filter(|_| whole >= length + 3).ok_or_else(damaged)? else { return Err(damaged()) };
        if flags & 8 != 0 {
            return Err(not_supported("the file has frames that are decoded and not shown"));
        }
        let is_sync = if is_simple { flags & 0x80 != 0 } else { around.is_sync };
        let lacing = flags >> 1 & 3;
        let mut at = length + 3;
        let mut sizes: Vec<u64> = Vec::new();
        if lacing == 0 {
            sizes.push((whole - at) as u64);
        } else {
            // The sizes of 256 frames have up to 8 bytes each, or a byte for every 255 bytes
            // of the frames and one more.
            let d = self.window.get(range.start, whole.min((1 << 12) + whole / 255))?;
            let d = &d[..d.len().min(whole)];
            let count = *d.get(at).ok_or_else(damaged)? as usize + 1;
            at += 1;
            if lacing == 2 {
                let rest = whole - at;
                if rest % count != 0 {
                    return Err(damaged());
                }
                sizes = vec![(rest / count) as u64; count];
            } else {
                let mut last = 0i64;
                for index in 1..count {
                    if lacing == 1 {
                        last = 0;
                        loop {
                            let byte = *d.get(at).ok_or_else(damaged)?;
                            at += 1;
                            last += byte as i64;
                            if byte != 255 {
                                break;
                            }
                        }
                    } else {
                        let (value, length, _) = self::number(d.get(at..).unwrap_or_default()).ok_or_else(damaged)?;
                        at += length;
                        // All but the first one are differences.
                        last += value as i64 - if index > 1 { (1i64 << (7 * length - 1)) - 1 } else { 0 };
                    }
                    sizes.push(u64::try_from(last).map_err(|_| damaged())?);
                }
                let known = sizes.iter().try_fold(at as u64, |sum, size| sum.checked_add(*size)).ok_or_else(damaged)?;
                sizes.push((whole as u64).checked_sub(known).ok_or_else(damaged)?);
            }
        }

        let (scale, track) = (self.scale as i128, &self.tracks[index]);
        let relative = i16::from_be_bytes([a, b]) as i128;
        let ticks = match track.entry.scale {
            1.0 => (time as i128 + relative) * scale,
            factor => time as i128 * scale + (relative as f64 * factor * scale as f64).round() as i128,
        };
        let begins = i64::try_from(ticks - track.entry.delay as i128).ok().filter(|time| time.abs() < 1 << 60);
        let begins = begins.ok_or_else(|| invalid("a block has an impossible time"))?;
        let duration = around.duration.map(|ticks| (ticks as f64 * track.entry.scale * scale as f64).min(1e18) as i64);
        let (count, period) = (sizes.len() as i64, track.entry.period);
        let step = duration.map(|duration| duration / count).or(period.map(|period| period as i64));
        let mut offset = range.start + at as u64;
        if track.described.is_none() {
            let most = sizes.first().map_or(0, |&size| size.min(1 << 12)) as usize;
            let d = self.window.get(offset, most)?;
            let first = [&self.tracks[index].entry.prefix[..], &d[..d.len().min(most)]].concat();
            let described = describe(&self.tracks[index].entry, &first)?;
            self.tracks[index].length = described.length;
            self.tracks[index].described = Some(described);
        }
        let length = self.tracks[index].length;
        if count > 1 && length == Length::Unknown && step.is_none() {
            return Err(not_supported("the file does not state when the frames in a block begin"));
        }
        for (number, size) in (0..).zip(sizes) {
            let size32 = u32::try_from(size).map_err(|_| not_supported("a frame has more than 4 GiB"))?;
            let d = self.window.get(offset, (size as usize).min(16))?;
            let prefix = &self.tracks[index].entry.prefix;
            let head = [&prefix[..], &d[..d.len().min(size as usize).min(16)]].concat();
            let samples = length.of(&head, size32.saturating_add(prefix.len() as u32));
            let samples = samples.ok_or_else(|| corrupt("invalid_bitstream", &format!("the frame at the position {offset} does not state its length")))?;
            let is_last = number + 1 == count;
            self.tracks[index].frames.push(Frame {
                offset,
                size: size32,
                time: begins.saturating_add(number * step.unwrap_or(0)),
                is_timed: number == 0,
                samples,
                duration: if count == 1 { duration } else { duration.and(step) },
                discarded: if is_last { around.discarded.max(0) } else { 0 } + if number == 0 { around.discarded.min(0) } else { 0 },
                is_sync,
            });
            offset += size;
        }
        Ok(())
    }

    /// Read a `BlockGroup`.
    fn group(&mut self, range: Range<u64>, time: u64) -> R<()> {
        let (mut block, mut around, mut at) = (None, Around { is_sync: true, ..Around::default() }, range.start);
        while at < range.end {
            let element = header(self.window.get(at, 12)?, at)?;
            let end = element.end.filter(|&end| end <= range.end).ok_or_else(|| invalid("an element is longer than the one around it"))?;
            let short = (end - element.body).min(8) as usize;
            let content = || -> R<Vec<u8>> { self.window.input.bytes(element.body, short) };
            match element.id {
                0xA1 => block = Some(element.body..end),
                0x9B => around.duration = Some(unsigned(&content()?)?),
                0xFB => around.is_sync = false,
                0x75A2 => around.discarded = signed(&content()?)?,
                0x75A1 => self.leave_out("Cluster/BlockGroup/BlockAdditions"),
                0xA4 => return Err(not_supported("the configuration of a decoder changes within a track")),
                // The priority of a block, when it refers to others, and what else old files
                // state about it.
                0xFA | 0xFD | 0x8E | 0xC8 | 0xBF | 0xEC => {}
                other => self.leave_out(format!("Cluster/BlockGroup/{other:X}")),
            }
            at = end;
        }
        let block = block.ok_or_else(|| invalid("a group has no block"))?;
        self.block(block, time, around, false)
    }

    /// Read the cluster `cluster`, which ends at `limit` at the latest, and return
    /// where it ends. Without a stated length, that is where another element of the
    /// segment begins. `is_open` tells whether the file may end inside of it.
    fn cluster(&mut self, cluster: Element, limit: u64, is_open: bool) -> R<(u64, bool)> {
        let end = cluster.end.unwrap_or(limit);
        let (mut at, mut time) = (cluster.body, None);
        while at < end.min(limit) {
            let element = match header(self.window.get(at, 12)?, at) {
                Err(e) if e.code == "truncated" && is_open => return Ok((at, true)),
                element => element?,
            };
            if cluster.end.is_none() && is_top_level(element.id) {
                return Ok((at, false));
            }
            let until = element.end.ok_or_else(|| invalid("an element in a cluster states no length"))?;
            if until > limit {
                return if is_open { Ok((at, true)) } else { Err(cut_off()) };
            }
            if until > end {
                return Err(invalid("an element is longer than the one around it"));
            }
            let begins = || time.ok_or_else(|| invalid("a cluster has a block in front of its time"));
            match element.id {
                0xE7 => time = Some(unsigned(&self.window.input.bytes(element.body, (until - element.body).min(8) as usize)?)?),
                0xA3 => self.block(element.body..until, begins()?, Around::default(), true)?,
                0xA0 => self.group(element.body..until, begins()?)?,
                0xAF => return Err(unsupported("unsupported_combination", "the file is encrypted")),
                // Positions, lengths and tracks without sound of old files, a checksum,
                // and empty space.
                0xA7 | 0xAB | 0x5854 | 0xBF | 0xEC => {}
                other => self.leave_out(format!("Cluster/{other:X}")),
            }
            at = until;
        }
        Ok((at, end > limit))
    }
}

fn is_top_level(id: u32) -> bool {
    matches!(id, EBML | SEGMENT | CLUSTER | TRACKS | INFO | CHAPTERS | ATTACHMENTS | TAGS) || INDEXES.contains(&id)
}

/// The type of the document, if `source` begins with a header of EBML.
fn document_type<S: Source + ?Sized>(source: &S) -> R<Option<(String, u64)>> {
    let d = source.bytes(0, 4096)?;
    if !d.starts_with(&EBML.to_be_bytes()) {
        return Ok(None);
    }
    let Ok(Element { body, end: Some(end), .. }) = header(&d, 0) else { return Ok(None) };
    let Some(fields) = d.get(body as usize..end as usize).and_then(|d| children(d).ok()) else { return Ok(None) };
    let document = fields.iter().find(|field| field.0 == 0x4282).map(|field| string(field.1));
    Ok(document.map(|document| (document, end)))
}

/// Whether `source` is a file of this format.
pub fn is_matroska<S: Source + ?Sized>(source: &S) -> R<bool> {
    Ok(document_type(source)?.is_some_and(|(document, _)| matches!(&*document, "matroska" | "webm")))
}

// ===================== Chapters =====================

/// The chapters of the edition that players use, in units of
/// [`chapters::TIMESCALE`].
fn read_chapters(d: &[u8], left_out: &mut Vec<String>) -> R<Vec<(u64, String)>> {
    let editions: Vec<_> = children(d)?.into_iter().filter(|child| child.0 == 0x45B9).map(|child| children(child.1)).collect::<R<_>>()?;
    let states = |edition: &Vec<(u32, &[u8])>, flag: u32| edition.iter().any(|field| field.0 == flag && unsigned(field.1).is_ok_and(|value| value == 1));
    let Some(edition) = editions.iter().find(|edition| states(edition, 0x45DB)).or(editions.first()) else { return Ok(Vec::new()) };
    if states(edition, 0x45DD) {
        return Err(not_supported("the file plays its parts in the order of its chapters (ordered chapters)"));
    }
    if editions.len() > 1 {
        left_out.push("Chapters/EditionEntry".to_string());
    }
    let mut found = Vec::new();
    for (_, d) in edition.iter().filter(|field| field.0 == 0xB6) {
        let (mut start, mut title, mut is_shown) = (None, None, true);
        for (id, d) in children(d)? {
            match id {
                0x91 => start = Some(unsigned(d)? / (SECOND as u64 / chapters::TIMESCALE as u64)),
                0x98 => is_shown &= unsigned(d)? == 0,
                0x4598 => is_shown &= unsigned(d)? == 1,
                0x80 if title.is_none() => title = children(d)?.iter().find(|field| field.0 == 0x85).map(|field| string(field.1)),
                0xB6 => left_out.push("Chapters/EditionEntry/ChapterAtom/ChapterAtom".to_string()),
                _ => {}
            }
        }
        match start {
            Some(start) if is_shown => found.push((start, title.unwrap_or_default())),
            _ => left_out.push("Chapters/EditionEntry/ChapterAtom".to_string()),
        }
    }
    found.sort();
    Ok(found)
}

// ===================== Times =====================

/// A rate of pictures, as a fraction, of which each one lasts `period` nanoseconds.
fn rate_of(period: u64) -> Option<(u32, u32)> {
    // More than a million a second are no pictures.
    (period >= 1000).then_some(())?;
    let fits = |&(number, divisor): &(u32, u32)| (SECOND as f64 * divisor as f64 / number as f64 - period as f64).abs() <= 1.0;
    let per_second = SECOND as f64 / period as f64;
    let thousand = (per_second * 1.001).round() as u32 * 1000;
    let candidates = [(per_second.round() as u32, 1), (thousand, 1001), ((per_second * 1000.0).round() as u32, 1000)];
    candidates.into_iter().filter(|c| c.0 > 0).find(fits)
}

/// A timescale for times that are whole numbers of ticks, and the units of it that
/// `time` has, in nanoseconds.
fn units(time: i64, timescale: u32) -> i64 {
    (2 * time as i128 * timescale as i128 + SECOND as i128).div_euclid(2 * SECOND as i128) as i64
}

fn timescale_of(tick: u64) -> u32 {
    match SECOND as u64 % tick {
        0 => (SECOND as u64 / tick).clamp(1, 1_000_000) as u32,
        _ => 1_000_000,
    }
}

/// When the frames begin, in units of the timescale, which comes first. If all times
/// lie on the grid of the period that the track states, as far as times of whole
/// ticks can, they are those of the grid.
fn on_grid(frames: &[Frame], order: &[usize], period: Option<u64>, tick: u64) -> (u32, Vec<i64>) {
    let grid = || {
        let (number, divisor) = rate_of(period?)?;
        // At 25 per second, a picture would last one unit, as a sample of uncompressed
        // sound does. Writers have finer units, and readers may count on it.
        let finer = 10_000u32.div_ceil(number);
        let (number, divisor) = (number * finer, divisor * finer);
        let first = frames[*order.first()?].time;
        let length = SECOND as f64 * divisor as f64 / number as f64;
        let begins = units(first, number);
        let (mut times, mut last) = (vec![0; frames.len()], -1);
        for &index in order {
            let distance = (frames[index].time - first) as f64;
            let step = (distance / length).round();
            ((distance - step * length).abs() <= tick as f64 + 1.0 && step as i64 > last).then_some(())?;
            last = step as i64;
            times[index] = begins + last * divisor as i64;
        }
        Some((number, times))
    };
    grid().unwrap_or_else(|| {
        let timescale = timescale_of(tick);
        (timescale, frames.iter().map(|frame| units(frame.time, timescale)).collect())
    })
}

pub(crate) struct Timed {
    pub timescale: u32,
    pub samples: Samples,
    pub played: Vec<Played>,
}

fn too_long() -> crate::PErr {
    foreign::too_long()
}

/// Frames that are each shown until the next one. They are in the order in which
/// they are decoded.
fn shown(frames: &[Frame], entry: &Entry, tick: u64, end: Option<i64>) -> R<Timed> {
    let mut order: Vec<usize> = (0..frames.len()).collect();
    order.sort_by_key(|&index| frames[index].time);
    let (timescale, times) = on_grid(frames, &order, entry.period, tick);
    let last = order[order.len() - 1];
    let begins = |number: usize| times[order[number]];
    // How long the last one is shown.
    let before = order.len().checked_sub(2).map(|number| times[last] - begins(number));
    let stated = frames[last].duration.or(entry.period.map(|period| period as i64)).map(|length| units(length, timescale));
    // Writers state for how long the last frame of sound is heard, next to what of it is
    // not. Both together are about as long as the frames in front of it then.
    let discarded = units(frames[last].discarded.max(0), timescale);
    let both = stated.map(|length| length + discarded).filter(|both| {
        let near = 2 * units(tick as i64, timescale) + 1;
        discarded > 0 && before.is_some_and(|before| (both - before).abs() <= near)
    });
    let until_end = || end.map(|end| units(end, timescale) - times[last]);
    let length = [both, stated, before, until_end()].into_iter().flatten().find(|&length| length > 0).unwrap_or(1);

    let place = |number: usize| (frames[number].offset, frames[number].size, frames[number].is_sync || entry.kind != 1);
    let (samples, delay) = foreign::in_order(place, &times, &order, length)?;
    let (first, total) = (begins(0), samples.length());
    let hidden = (-first).clamp(0, total);
    let discarded = discarded.min(length);
    let played = Played { start: first.max(0), media: delay + hidden, length: (total - hidden - discarded).max(1) };
    Ok(Timed { timescale, samples, played: vec![played] })
}

/// Frames of sound that follow each other without a gap, unless their times say
/// otherwise.
///
/// `is_pcm`: then a movie has a sample for each point in time.
pub(crate) fn heard(frames: &[Frame], rate: u32, tick: u64, delay: u64, is_pcm: bool) -> R<Timed> {
    let mut samples = Samples::default();
    let mut played: Vec<Played> = Vec::new();
    // When the start of the media would be heard, as the last frame has it. And whether
    // something between that frame and the next one is not played.
    let (mut origin, mut is_cut): (Option<i64>, bool) = (None, false);
    let near = 2 * units(tick as i64, rate) + 1;
    let delay = units(i64::try_from(delay).unwrap_or(i64::MAX), rate);
    for frame in frames {
        let (at, length) = (samples.length(), frame.samples as i64);
        let (count, duration) = if is_pcm { (frame.samples, 1) } else { (1, frame.samples) };
        let (offset, size) = (frame.offset, frame.size / count.max(1));
        samples.push(count, &Sample { offset, size, time: at, duration, shift: 0, sync: true, depends: 0, entry: 0 });
        let discarded = units(frame.discarded.saturating_abs(), rate).min(length);
        let (front, back) = if frame.discarded < 0 { (discarded, 0) } else { (0, discarded) };
        if front + back == length {
            is_cut = true;
            continue;
        }
        // Times are rounded to ticks, and clocks drift. Half a frame is not heard.
        let most = if is_cut || front > 0 { near } else { near.max(length / 2) };
        let time = units(frame.time, rate);
        if origin.is_none_or(|origin| frame.is_timed && (time - origin - at).abs() > most) {
            // What begins where the part in front of it ends, as far as ticks can tell,
            // follows it without a gap.
            let end = played.last().map(|before| before.start + before.length);
            let begins = end.filter(|end| (time + front - end).abs() <= near).unwrap_or(time + front);
            origin = Some(begins - front - at);
        }
        // Even if that is less than a sample.
        is_cut = frame.discarded > 0;
        let begins = origin.unwrap_or(0) + at;
        // So many samples at the start of the track are never played, whatever their time is.
        let (mut front, back) = (front.max(-begins).max(delay - at), back);
        if front + back >= length {
            continue;
        }
        // A part that begins before the end of the one in front of it cuts that off.
        front = front.max(0);
        let start = begins + front;
        while let Some(before) = played.last_mut().filter(|before| before.start + before.length > start) {
            before.length = start - before.start;
            if before.length > 0 {
                break;
            }
            played.pop();
        }
        let (media, length) = (at + front, length - front - back);
        match played.last_mut() {
            Some(before) if before.start + before.length == start && before.media + before.length == media => before.length += length,
            _ => played.push(Played { start, media, length }),
        }
    }
    Ok(Timed { timescale: rate, samples, played })
}

// ===================== The movie =====================

/// The samples and the look of a track of subtitles.
struct Texts {
    timed: Timed,
    look: Look,
    bytes: Vec<u8>,
    removed: usize,
}

fn texts(input: &Input, track: &Track, picture: (f64, f64), end: i64) -> R<Texts> {
    let is_web = track.entry.codec != "S_TEXT/UTF8" && track.entry.codec != "S_TEXT/ASCII";
    let frames = &track.frames;
    let (mut cues, mut removed) = (Vec::new(), 0);
    for (number, frame) in frames.iter().enumerate() {
        let text = String::from_utf8_lossy(&input.bytes(frame.offset, frame.size as usize)?).into_owned();
        // In old files of WebM, the name and the settings of a cue are in front.
        let text = if track.entry.codec.starts_with("D_WEBVTT") { text.splitn(3, '\n').nth(2).unwrap_or("") } else { &text };
        let next = || frames.get(number + 1).map_or(end, |next| next.time);
        let until = frame.duration.map_or_else(next, |duration| frame.time.saturating_add(duration));
        let [start, until] = [frame.time, until].map(|time| (time.max(0) / 1_000_000) as u64);
        let (cue, without) = subtitles::cue(start, until, text, is_web).map_err(|e| {
            let message = format!("the subtitle at {start} ms of the track {} cannot be read: {}", track.entry.number, e.message);
            crate::PErr { message, ..e }
        })?;
        cues.extend(cue);
        removed += without;
    }
    cues.sort_by_key(|cue| cue.start);
    let (width, height) = picture;
    let size = |value: f64| value.round().clamp(1.0, u16::MAX as f64) as u16;
    let look = Look { width: size(width), height: size(0.15 * height), font_size: (0.05 * height).round().clamp(1.0, 255.0) as u8 };
    let end = cues.iter().map(|cue| cue.end).max().unwrap_or(1).max(1);
    let (mut samples, mut bytes) = (Samples::default(), Vec::new());
    for (time, shown) in Changes::new(&cues, end) {
        let content = look.sample(&shown)?;
        let duration = u32::try_from(time.end - time.start).map_err(|_| too_long())?;
        let (offset, size) = (bytes.len() as u64, content.len() as u32);
        samples.push(1, &Sample { offset, size, time: time.start as i64, duration, shift: 0, sync: true, depends: 0, entry: 0 });
        bytes.extend(content);
    }
    let played = vec![Played { start: 0, media: 0, length: samples.length() }];
    Ok(Texts { timed: Timed { timescale: 1000, samples, played }, look, bytes, removed })
}

/// The letters of a language that `mdhd` states. If there is a tag of BCP 47, the older
/// element does not count (RFC 9559, §5.1.4.1.20).
fn language(entry: &Entry) -> [u8; 3] {
    language_code(entry.language_tag.as_deref().unwrap_or(&entry.language))
}

/// The code of ISO 639-2/T for a language that a file states with another one.
pub(crate) fn language_code(stated: &str) -> [u8; 3] {
    let stated = stated.split('-').next().unwrap_or_default().to_ascii_lowercase();
    let letters = match stated.len() {
        2 => LANGUAGES.split(' ').find_map(|known| known.strip_prefix(&*stated)).unwrap_or("und"),
        _ => OTHER_CODES.split(' ').find_map(|known| known.strip_prefix(&*stated)).unwrap_or(&stated),
    };
    letters.as_bytes().try_into().ok().filter(|letters: &[u8; 3]| letters.iter().all(u8::is_ascii_lowercase)).unwrap_or(*b"und")
}

/// The codes of ISO 639-1, each with that of ISO 639-2/T, which movies use.
const LANGUAGES: &str = "aaaar ababk aeave afafr akaka amamh anarg arara asasm avava ayaym azaze babak bebel bgbul bhbih bibis bmbam \
    bnben bobod brbre bsbos cacat ceche chcha cocos crcre csces cuchu cvchv cycym dadan dedeu dvdiv dzdzo eeewe elell eneng eoepo \
    esspa etest eueus fafas ffful fifin fjfij fofao frfra fyfry gagle gdgla glglg gngrn guguj gvglv hahau heheb hihin hohmo hrhrv \
    hthat huhun hyhye hzher iaina idind ieile igibo iiiii ikipk ioido isisl itita iuiku jajpn jvjav kakat kgkon kikik kjkua kkkaz \
    klkal kmkhm knkan kokor krkau kskas kukur kvkom kwcor kykir lalat lbltz lglug lilim lnlin lolao ltlit lulub lvlav mgmlg mhmah \
    mimri mkmkd mlmal mnmon mrmar msmsa mtmlt mymya nanau nbnob ndnde nenep ngndo nlnld nnnno nonor nrnbl nvnav nynya ococi ojoji \
    omorm orori ososs papan pipli plpol pspus ptpor quque rmroh rnrun roron rurus rwkin sasan scsrd sdsnd sesme sgsag shhbs sisin skslk \
    slslv smsmo snsna sosom sqsqi srsrp ssssw stsot susun svswe swswa tatam tetel tgtgk ththa titir tktuk tltgl tntsn toton trtur \
    tstso tttat twtwi tytah uguig ukukr ururd uzuzb veven vivie vovol wawln wowol xhxho yiyid yoyor zazha zhzho zuzul";

/// The codes of ISO 639-2/B that differ, which Matroska uses, each with that of 639-2/T.
pub(crate) const OTHER_CODES: &str = "albsqi armhye baqeus burmya chizho czeces dutnld frefra geokat gerdeu greell iceisl macmkd maomri maymsa \
    perfas rumron sloslk tibbod welcym";

/// The matrix that turns a picture of this size counterclockwise by `angle` degrees,
/// and moves it back to where it was.
fn turned(angle: f64, (width, height): (f64, f64)) -> [f64; 6] {
    match angle.rem_euclid(360.0) {
        90.0 => [0.0, -1.0, 1.0, 0.0, 0.0, width],
        180.0 => [-1.0, 0.0, 0.0, -1.0, width, height],
        270.0 => [0.0, 1.0, -1.0, 0.0, height, 0.0],
        _ => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
    }
}

/// The movie that the file `input` is for the other components.
pub fn read(input: Input) -> R<(Input, Foreign)> {
    let length = input.length();
    let Some((_, mut at)) = document_type(&input)? else { return Err(invalid("the file has no header of EBML")) };
    let mut window = Window { input: &input, at: 0, bytes: Vec::new() };
    // Empty space may lie in front of the segment.
    let segment = loop {
        if at >= length {
            return Err(corrupt("missing_required_box", "the file has no segment"));
        }
        let element = header(window.get(at, 12)?, at)?;
        if element.id == SEGMENT {
            break element;
        }
        at = element.end.ok_or_else(|| invalid("an element states no length"))?;
    };

    // The tracks and the length of a tick come first, wherever they are.
    let whole = |element: &Element, name: &str| -> R<Vec<u8>> {
        let end = element.end.ok_or_else(|| invalid(format!("{name} states no length")))?;
        if end > length {
            return Err(cut_off());
        }
        if end - element.body > LONGEST {
            return Err(not_supported(&format!("{name} has more than 256 MiB")));
        }
        let content = input.bytes(element.body, (end - element.body) as usize)?;
        match is_intact(&content) {
            true => Ok(content),
            false => Err(invalid(format!("{name} does not match its checksum"))),
        }
    };
    let limit = segment.end.unwrap_or(length).min(length);
    let (mut info, mut entries, mut at) = (None, None, segment.body);
    while at < limit && (info.is_none() || entries.is_none()) {
        let element = header(window.get(at, 12)?, at)?;
        match element.id {
            INFO if info.is_none() => info = Some(read_info(&whole(&element, "Info")?)?),
            TRACKS if entries.is_none() => {
                let d = whole(&element, "Tracks")?;
                let tracks = children(&d)?.into_iter().filter(|child| child.0 == 0xAE).map(|child| read_track(child.1));
                entries = Some(tracks.collect::<R<Vec<Entry>>>()?);
            }
            _ => {}
        }
        let Some(end) = element.end else { break };
        at = end;
    }
    let info = info.ok_or_else(|| corrupt("missing_required_box", "the file has no Info element, or it lies behind an open cluster"))?;
    let entries = entries.ok_or_else(|| corrupt("missing_required_box", "the file has no Tracks element, or it lies behind an open cluster"))?;
    // While a file is recorded, neither its length nor that of its segment is known.
    let is_open = segment.end.is_none() || info.duration.is_none();
    if segment.end.is_some_and(|end| end > length) && !is_open {
        return Err(cut_off());
    }

    let mut numbers = BTreeMap::new();
    for (index, entry) in entries.iter().enumerate() {
        if numbers.insert(entry.number, index).is_some() {
            return Err(invalid(format!("two tracks have the number {}", entry.number)));
        }
    }
    let tracks = entries.into_iter().map(|entry| Track { entry, length: Length::Unknown, described: None, frames: Vec::new() });
    let mut reader = Reader { window, scale: info.scale, tracks: tracks.collect(), numbers, left_out: BTreeMap::new() };
    let mut facts = Facts { title: info.title.clone(), ..Facts::default() };
    // 97 years, 25 of them leap years, lie between the starts of both counts.
    facts.created = info.date.map_or(0, |date| (date.div_euclid(SECOND) + 35_430 * 86_400).max(0) as u64);

    let (mut at, mut is_cut) = (segment.body, false);
    while at < limit && !is_cut {
        let element = match header(reader.window.get(at, 12)?, at) {
            Err(e) if e.code == "truncated" && is_open => break,
            element => element?,
        };
        if matches!(element.id, EBML | SEGMENT) {
            if segment.end.is_none() {
                return Err(not_supported("the file consists of several segments"));
            }
            return Err(invalid("a segment contains another one"));
        }
        if element.id == CLUSTER {
            (at, is_cut) = reader.cluster(element, limit, is_open)?;
            continue;
        }
        let end = element.end.ok_or_else(|| invalid("an element states no length"))?;
        if end > limit {
            if is_open {
                break;
            }
            return Err(cut_off());
        }
        match element.id {
            CHAPTERS => {
                let mut left_out = Vec::new();
                facts.chapters = read_chapters(&whole(&element, "Chapters")?, &mut left_out)?;
                left_out.into_iter().for_each(|path| reader.leave_out(path));
            }
            ATTACHMENTS => reader.leave_out("Attachments"),
            TAGS => reader.leave_out("Tags"),
            INFO | TRACKS | 0xBF | 0xEC => {}
            id if INDEXES.contains(&id) => {}
            other => reader.leave_out(format!("{other:X}")),
        }
        at = end;
    }
    let unrecognized = length - at;
    if segment.end.is_some() && at < length && document_type(&input.part(at..length))?.is_some() {
        return Err(not_supported("the file consists of several segments"));
    }
    movie(&input, info, reader, facts, unrecognized)
}

fn movie(input: &Input, info: Segment, reader: Reader, mut facts: Facts, unrecognized: u64) -> R<(Input, Foreign)> {
    let Reader { tracks, mut left_out, .. } = reader;
    let length = input.length();
    let tick = info.scale;
    let stated_end = info.duration.map(|duration| (duration * tick as f64).min(1e18) as i64);
    let mut leave_out = |path: String| *left_out.entry(path).or_default() += 1;
    // New data lies behind the file.
    let (mut tail, mut at) = (Vec::new(), length);
    let mut add = |content: Input| {
        let place = at;
        at += content.length();
        tail.push(content);
        place
    };
    let picture = tracks.iter().find(|track| track.entry.kind == 1).map(|track| {
        let (width, height) = size_of(&track.entry);
        if track.entry.roll.rem_euclid(180.0) == 90.0 { (height, width) } else { (width, height) }
    });
    let picture = picture.unwrap_or((640.0, 360.0));
    let last = tracks.iter().flat_map(|track| &track.frames).map(|frame| frame.time.saturating_add(frame.duration.unwrap_or(0))).max();
    let end = stated_end.unwrap_or(0).max(last.unwrap_or(0));
    // Players choose one track of each kind.
    let chosen = |kind: u64| {
        let mut of_kind = tracks.iter().enumerate().filter(|(_, track)| track.entry.kind == kind && track.entry.is_enabled);
        let first = of_kind.clone().next();
        let default = of_kind.find(|(_, track)| track.entry.is_default);
        // Subtitles are only shown if the file says so.
        default.or(first.filter(|_| kind == 2)).map(|(index, _)| index)
    };
    let (sound, text) = (chosen(2), chosen(17));

    let mut made = Vec::new();
    for (index, track) in tracks.iter().enumerate() {
        let entry = &track.entry;
        entry.left_out.iter().for_each(|path| leave_out(format!("Tracks/TrackEntry[{index}]/{path}")));
        if entry.is_forced {
            leave_out(format!("Tracks/TrackEntry[{index}]/FlagForced"));
        }
        let handler = match entry.kind {
            1 => b"vide",
            2 => b"soun",
            17 => b"sbtl",
            _ => b"data",
        };
        let is_text = matches!(&*entry.codec, "S_TEXT/UTF8" | "S_TEXT/ASCII" | "S_TEXT/WEBVTT" | "D_WEBVTT/SUBTITLES" | "D_WEBVTT/CAPTIONS");
        let mut groups = Vec::new();
        let mut size = if entry.kind == 1 { size_of(entry) } else { (0.0, 0.0) };
        let (timed, content) = if is_text && !entry.is_encrypted && !entry.is_compressed && entry.prefix.is_empty() {
            let Texts { mut timed, look, bytes, removed } = texts(input, track, picture, end)?;
            if removed > 0 {
                leave_out(format!("Tracks/TrackEntry[{index}]: styles and positions of subtitles"));
            }
            size = (look.width as f64, look.height as f64);
            let origin = add(bytes.into());
            let chunks = timed.samples.chunks().iter().map(|chunk| crate::movie::Chunk { offset: origin + chunk.offset, ..*chunk });
            timed.samples.place(chunks.collect());
            (timed, look.entry())
        } else {
            let described = match &track.described {
                Some(described) => described,
                None => &describe(entry, &[])?,
            };
            let mut frames = track.frames.clone();
            if described.frames_have_header || !entry.prefix.is_empty() {
                for frame in &mut frames {
                    let more = entry.prefix.len() as u32 + if described.frames_have_header { 8 } else { 0 };
                    let size = frame.size.checked_add(more).ok_or_else(too_long)?;
                    let front = if described.frames_have_header { [&size.to_be_bytes()[..], b"icpf"].concat() } else { Vec::new() };
                    let data = input.part(frame.offset..frame.offset + frame.size as u64);
                    (frame.offset, frame.size) = (add(Input::joined([[front, entry.prefix.clone()].concat().into(), data])), size);
                }
            }
            let timed = match described.length {
                _ if frames.is_empty() => Timed { timescale: timescale_of(tick), samples: Samples::default(), played: Vec::new() },
                Length::Unknown => {
                    let inner = frames.split_last().map_or(&[][..], |(_, inner)| inner);
                    if entry.kind == 2 && inner.iter().any(|frame| frame.discarded != 0) {
                        leave_out(format!("Tracks/TrackEntry[{index}]: DiscardPadding in front of the last frame"));
                    }
                    shown(&frames, entry, tick, stated_end)?
                }
                length => {
                    let mut timed = heard(&frames, described.rate, tick, entry.delay, matches!(length, Length::Bytes(_)))?;
                    if let (Length::Blocks(_), Some(config)) = (length, adpcm_file::Config::of_windows(&entry.private)?) {
                        timed.samples = config.divided(timed.samples)?;
                    }
                    timed
                }
            };
            // So many samples does a decoder need before it is right. Every frame of AAC
            // needs the one in front of it. Movies have to say so: without that, Apple's
            // software takes the start of the sound for the work of an encoder.
            let is_aac = entry.codec.starts_with("A_AAC");
            if (entry.preroll > 0 || is_aac) && entry.kind == 2 && timed.samples.count() > 0 {
                let average = (timed.samples.length() / timed.samples.count() as i64).max(1);
                let count = (units(entry.preroll.min(10 * SECOND as u64) as i64, timed.timescale) + average - 1).div_euclid(average);
                groups = foreign::roll(timed.samples.count() as u32, count.clamp(1, 1000) as u16)?;
            }
            (timed, described.entry.clone())
        };
        let is_chosen = match entry.kind {
            2 => sound == Some(index),
            17 => text == Some(index),
            _ => entry.is_enabled,
        };
        let matrix = match entry.kind {
            1 => turned(entry.roll, size),
            17 => [1.0, 0.0, 0.0, 1.0, 0.0, (picture.1 - size.1).max(0.0)],
            _ => turned(0.0, size),
        };
        if entry.kind == 1 && entry.roll.rem_euclid(90.0) != 0.0 {
            return Err(unsupported("unsupported_format", "the pictures are turned by an angle that is no multiple of 90 degrees"));
        }
        made.push(ForeignTrack {
            handler: *handler,
            entry: content,
            timescale: timed.timescale,
            samples: timed.samples,
            played: timed.played,
            size,
            matrix,
            language: language(entry),
            language_tag: entry.language_tag.clone(),
            name: entry.name.clone(),
            is_enabled: is_chosen,
            groups,
        });
    }
    facts.chapters.iter_mut().for_each(|(_, title)| {
        while title.len() > 255 {
            title.pop();
        }
    });
    let data = Input::joined([input.clone()].into_iter().chain(tail));
    let (movie, has_chapters) = foreign::movie(data, made, facts)?;
    if !has_chapters {
        leave_out("Chapters".to_string());
    }
    let left_out = left_out.into_iter().map(|(path, count)| if count > 1 { format!("{path} ({count} times)") } else { path });
    Ok((movie, Foreign { format: "matroska,webm", size: length, unrecognized, left_out: left_out.collect() }))
}

/// The size in which the pictures of a track are shown, before they are turned.
fn size_of(entry: &Entry) -> (f64, f64) {
    let [left, top, right, bottom] = entry.picture.cropped.map(f64::from);
    let (width, height) = (entry.picture.width as f64 - left - right, entry.picture.height as f64 - top - bottom);
    match (entry.display, entry.picture.pixel) {
        (Some((across, down, 0)), _) => (across as f64, down as f64),
        (_, Some((across, down))) => (width * across as f64 / down as f64, height),
        _ => (width, height),
    }
}

#[cfg(test)]
#[path = "matroska_tests.rs"]
mod tests;
