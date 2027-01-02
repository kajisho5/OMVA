//! MPEG transport streams (Rec. ITU-T H.222.0): packets, tables, the elementary
//! streams in them, and the movie that they are for the other components. The rules
//! are those of docs/mpegts-spec.md.

use crate::byte_stream::{Codec, Marks, Mpeg, Units, Video};
use crate::input::{Input, Source};
use crate::matroska::{heard, language_code, Frame, Timed};
use crate::mux::boxes::boxed;
use crate::mux::foreign::{self, Facts, Foreign, ForeignTrack, Played};
use crate::mux::new_entries;
use crate::sample_entry::aac_frames;
use crate::{corrupt, mpeg_audio, unsupported, PErr, R};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

/// The bytes of a packet that the standard describes.
const PACKET: usize = 188;
/// Ticks per second of the times in a stream, and how many there are before they begin
/// again.
const CLOCK: u32 = 90_000;
const TURN: i64 = 1 << 33;
/// An index has an entry for so many bytes of the file.
const STEP: u64 = 1 << 16;
/// So many packets are read at a time.
const PACKETS: usize = 4096;

fn invalid(message: impl AsRef<str>) -> PErr {
    corrupt("invalid_header", message.as_ref())
}

fn not_supported(message: impl AsRef<str>) -> PErr {
    unsupported("unsupported_format", message.as_ref())
}

// ===================== Packets =====================

/// How packets lie in the file.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Layout {
    /// From the start of one to that of the next.
    size: usize,
    /// What stands in front of the first byte that the standard describes.
    front: usize,
}

/// Alone, with four bytes of time in front of each, and with sixteen of parity behind it.
const LAYOUTS: [Layout; 3] = [Layout { size: 188, front: 0 }, Layout { size: 192, front: 4 }, Layout { size: 204, front: 0 }];

fn layout<S: Source + ?Sized>(source: &S) -> R<Option<Layout>> {
    let d = source.bytes(0, 5 * 204)?;
    Ok(LAYOUTS.into_iter().find(|layout| (0..5).all(|i| d.get(layout.front + i * layout.size) == Some(&0x47))))
}

pub fn is_transport<S: Source + ?Sized>(source: &S) -> R<bool> {
    Ok(layout(source)?.is_some())
}

/// A packet (§2.4.3.2).
struct Packet<'a> {
    stream: usize,
    is_start: bool,
    is_scrambled: bool,
    counter: u8,
    /// Whether the counter and the clock may jump here.
    is_discontinuous: bool,
    clock: Option<i64>,
    payload: &'a [u8],
    /// Whether it has bytes that only fill it, as the last packet of something needs them
    /// unless its content happens to fit.
    is_filled: bool,
}

impl Packet<'_> {
    fn read(d: &[u8]) -> Result<Packet<'_>, &'static str> {
        if d[0] != 0x47 {
            return Err("a packet does not begin with the byte 0x47");
        }
        if d[1] & 0x80 != 0 {
            return Err("a packet says that it contains an error of the transmission");
        }
        let mut packet = Packet {
            stream: (d[1] as usize & 0x1F) << 8 | d[2] as usize,
            is_start: d[1] & 0x40 != 0,
            is_scrambled: d[3] >> 6 != 0,
            counter: d[3] & 15,
            is_discontinuous: false,
            clock: None,
            payload: &[],
            is_filled: false,
        };
        let mut payload = 4;
        if d[3] & 0x20 != 0 {
            let length = d[4] as usize;
            payload = 5 + length;
            if payload > PACKET {
                return Err("the adaptation field of a packet is longer than the packet");
            }
            if length > 0 {
                packet.is_discontinuous = d[5] & 0x80 != 0;
                if d[5] & 0x10 != 0 && length >= 7 {
                    packet.clock = Some(d[6..11].iter().fold(0, |value, &byte| value << 8 | byte as i64) >> 7);
                }
            }
        }
        if d[3] & 0x20 != 0 {
            packet.is_filled = stated_length(&d[5..payload]) < payload - 5 || payload == 5;
        }
        if d[3] & 0x10 != 0 {
            packet.payload = &d[payload..PACKET];
        }
        Ok(packet)
    }
}

/// How many bytes of an adaptation field (§2.4.3.4) state something.
fn stated_length(d: &[u8]) -> usize {
    let Some(&flags) = d.first() else { return 0 };
    let clocks = [0x10, 0x08].into_iter().filter(|bit| flags & bit != 0).count() * 6;
    let mut length = 1 + clocks + (flags >> 2 & 1) as usize;
    for bit in [0x02, 0x01] {
        if flags & bit != 0 {
            length += 1 + d.get(length).map_or(0, |&more| more as usize);
        }
    }
    length
}

/// How far it is from `from` to `to`, two times of 33 bits, on the shorter way.
fn distance(from: i64, to: i64) -> i64 {
    (to - from + TURN / 2).rem_euclid(TURN) - TURN / 2
}

// ===================== Packetized elementary streams =====================

/// What the header of a PES packet states (§2.4.3.6).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Pes {
    /// How many bytes follow the header. `None` if it does not say.
    length: Option<usize>,
    time: Option<i64>,
}

/// Takes the headers of PES packets out of the payload of packets.
#[derive(Default)]
struct Strip {
    state: State,
}

#[derive(Default)]
enum State {
    /// Bytes that belong to no packet whose start was seen, or to one without content.
    #[default]
    Skip,
    Header(Vec<u8>),
    Content,
}

impl Strip {
    /// The content in the payload of a packet, and the header if it ends here.
    fn take<'a>(&mut self, is_start: bool, payload: &'a [u8]) -> Result<(Option<Pes>, &'a [u8]), &'static str> {
        if is_start {
            self.state = State::Header(Vec::new());
        }
        let header = match &mut self.state {
            State::Skip => return Ok((None, &[])),
            State::Content => return Ok((None, payload)),
            State::Header(header) => header,
        };
        let before = header.len();
        // A header has no more than 9 + 255 bytes.
        header.extend(&payload[..payload.len().min(264 - before)]);
        if header.len() >= 3 && header[..3] != [0, 0, 1] {
            return Err("the payload of a packet does not begin with the header of a PES packet");
        }
        if header.len() < 9 {
            return Ok((None, &[]));
        }
        // These have no further header. What is in them is no elementary stream.
        if matches!(header[3], 0xBC | 0xBE | 0xBF | 0xF0..=0xF2 | 0xF8 | 0xFF) {
            self.state = State::Skip;
            return Ok((None, &[]));
        }
        let length = 9 + header[8] as usize;
        if header.len() < length {
            return Ok((None, &[]));
        }
        if header[6] >> 6 != 2 {
            return Err("the header of a PES packet has a form that the standard does not know");
        }
        let time = |at: usize| {
            let d = header.get(at..at + 5).filter(|_| at + 5 <= length)?;
            let value = [d[0] >> 1 & 7, d[1], d[2] >> 1, d[3], d[4] >> 1].map(i64::from);
            Some(value[0] << 30 | value[1] << 22 | value[2] << 15 | value[3] << 7 | value[4])
        };
        let stated = (header[4] as usize) << 8 | header[5] as usize;
        let rest = (stated + 6).checked_sub(length);
        if stated > 0 && rest.is_none() {
            return Err("the header of a PES packet is longer than the packet");
        }
        let pes = Pes { length: rest.filter(|_| stated > 0), time: time(9).filter(|_| header[7] & 0x80 != 0) };
        self.state = State::Content;
        Ok((Some(pes), &payload[length - before..]))
    }
}

/// How a packet with content relates to the one before it on the same PID.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Arrival {
    Next,
    /// It is the same one again.
    Repeated,
    /// Others are missing between them.
    Late,
}

/// The last packet with content of a PID.
#[derive(Clone, Default)]
struct Seen(Option<[u8; PACKET]>);

impl Seen {
    fn take(&mut self, packet: &Packet, d: &[u8]) -> Arrival {
        let Some(last) = &self.0 else {
            self.0 = d.try_into().ok();
            return Arrival::Next;
        };
        // A packet may be sent twice (§2.4.3.3). Only its clock differs then.
        let front = if d[3] & 0x20 != 0 && d[4] >= 7 && d[5] & 0x10 != 0 { 12 } else { 4 };
        if last[..4] == d[..4] && last[front..] == d[front..] {
            return Arrival::Repeated;
        }
        let is_next = (last[3] + 1) & 15 == packet.counter || packet.is_discontinuous;
        self.0 = d.try_into().ok();
        if is_next { Arrival::Next } else { Arrival::Late }
    }
}

/// A part of an elementary stream: how many bytes of it stand in front, and between
/// which places of the file its packets lie.
struct Part {
    start: u64,
    from: u64,
    to: u64,
}

/// An elementary stream as bytes that follow each other. They are collected from the
/// packets when they are read.
struct Elementary {
    file: Input,
    layout: Layout,
    stream: usize,
    length: u64,
    index: Vec<Part>,
    /// The parts that were read last, by their number.
    recent: Mutex<VecDeque<(usize, Arc<Vec<u8>>)>>,
}

impl Elementary {
    fn part(&self, number: usize) -> R<Arc<Vec<u8>>> {
        let recent = || self.recent.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(known) = recent().iter().find(|part| part.0 == number) {
            return Ok(known.1.clone());
        }
        let &Part { from, to, .. } = &self.index[number];
        let changed = |_| PErr::new("io_error", "io_error", "the file has changed while it was read");
        let (mut strip, mut content, mut seen, mut at) = (Strip { state: State::Content }, Vec::new(), Seen::default(), from);
        // Other streams can lie between its packets, and much of them.
        while at < to {
            let count = (to - at).min((PACKETS * self.layout.size) as u64);
            for d in self.file.bytes(at, count as usize)?.chunks_exact(self.layout.size) {
                let d = &d[self.layout.front..][..PACKET];
                let packet = Packet::read(d).map_err(changed)?;
                if packet.stream != self.stream || packet.payload.is_empty() || seen.take(&packet, d) == Arrival::Repeated {
                    continue;
                }
                content.extend(strip.take(packet.is_start, packet.payload).map_err(changed)?.1);
            }
            at += count;
        }
        let content = Arc::new(content);
        let mut recent = recent();
        recent.push_front((number, content.clone()));
        recent.truncate(8);
        Ok(content)
    }
}

impl Source for Elementary {
    fn length(&self) -> u64 {
        self.length
    }

    fn read_at(&self, mut at: u64, mut into: &mut [u8]) -> R<()> {
        while !into.is_empty() {
            let number = self.index.partition_point(|part| part.start <= at).saturating_sub(1);
            let start = self.index.get(number).map_or(0, |part| part.start);
            let part = if self.index.is_empty() { Arc::default() } else { self.part(number)? };
            let found = part.get((at - start) as usize..).unwrap_or_default();
            let count = found.len().min(into.len());
            if count == 0 {
                return Err(PErr::new("io_error", "io_error", "read behind the end of the data"));
            }
            into[..count].copy_from_slice(&found[..count]);
            at += count as u64;
            into = &mut into[count..];
        }
        Ok(())
    }
}

// ===================== Tables =====================

/// Collects the sections of a table (§2.4.4).
#[derive(Default)]
struct Sections {
    content: Vec<u8>,
    is_open: bool,
}

impl Sections {
    /// The sections that end in this payload.
    fn take(&mut self, is_start: bool, payload: &[u8]) -> R<Vec<Vec<u8>>> {
        let mut found = Vec::new();
        let mut rest = payload;
        if is_start {
            let front = payload[0] as usize + 1;
            let (before, behind) = payload.split_at_checked(front).ok_or_else(|| invalid("a table begins behind the end of its packet"))?;
            if self.is_open {
                self.content.extend(&before[1..]);
                self.complete(&mut found)?;
            }
            (self.content, self.is_open) = (Vec::new(), true);
            rest = behind;
        }
        if self.is_open {
            self.content.extend(rest);
            self.complete(&mut found)?;
        }
        Ok(found)
    }

    fn complete(&mut self, found: &mut Vec<Vec<u8>>) -> R<()> {
        // Bytes with this value fill the rest of a packet.
        while self.content.first().is_some_and(|&kind| kind != 0xFF) && self.content.len() >= 3 {
            let length = 3 + ((self.content[1] as usize & 15) << 8 | self.content[2] as usize);
            if self.content.len() < length {
                return Ok(());
            }
            let rest = self.content.split_off(length);
            let section = std::mem::replace(&mut self.content, rest);
            // The bit tells that it has the long form, which ends with a checksum.
            if section[1] & 0x80 != 0 && checksum(&section) != 0 {
                return Err(corrupt("invalid_header", "a table of the stream does not match its checksum"));
            }
            found.push(section);
        }
        if self.content.first() == Some(&0xFF) {
            (self.content, self.is_open) = (Vec::new(), false);
        }
        Ok(())
    }
}

/// The checksum of Annex A. Over a section with its own checksum, it is 0.
fn checksum(d: &[u8]) -> u32 {
    d.iter().fold(u32::MAX, |sum, &byte| {
        (0..8).fold(sum ^ (byte as u32) << 24, |sum, _| sum << 1 ^ if sum >> 31 == 1 { 0x04C1_1DB7 } else { 0 })
    })
}

/// The descriptors in `d`: their numbers and contents.
fn descriptors(mut d: &[u8]) -> Vec<(u8, &[u8])> {
    let mut found = Vec::new();
    while let [kind, length, rest @ ..] = d {
        let Some((content, behind)) = rest.split_at_checked(*length as usize) else { break };
        found.push((*kind, content));
        d = behind;
    }
    found
}

/// What the table of a program states about one of its streams.
#[derive(Debug, Clone, PartialEq)]
struct Entry {
    stream: usize,
    kind: u8,
    codec: &'static str,
    language: [u8; 3],
}

/// How the samples of a stream are found.
#[derive(Clone, Copy, PartialEq)]
enum Form {
    Units(Codec),
    Mpeg,
    Sound,
    /// Each PES packet is one.
    Packets,
    /// The stream consists of sections and has no times.
    Sections,
}

/// The name of the codec of a stream (§2.4.4.10 and the sources that docs/mpegts-spec.md,
/// §4, names). `registered` is the format identifier of the program.
fn codec(kind: u8, described: &[(u8, &[u8])], registered: Option<&[u8]>) -> &'static str {
    let own = described.iter().find(|found| found.0 == 5).and_then(|found| found.1.get(..4));
    let is_disc = registered == Some(b"HDMV") || own == Some(b"HDMV");
    let has = |number: u8| described.iter().any(|found| found.0 == number);
    match kind {
        0x01 => "mpeg1video",
        0x02 => "mpeg2video",
        0x03 | 0x04 => "mp3",
        0x0F => "aac",
        0x10 => "mpeg4",
        0x11 => "aac_latm",
        0x1B => "h264",
        0x21 => "jpeg2000",
        0x24 => "hevc",
        0x33 => "vvc",
        0x15 => "timed_id3",
        0x80 if is_disc => "pcm_bluray",
        0x81 => "ac3",
        0x82 | 0x85 | 0x86 | 0xA2 if is_disc => "dts",
        0x83 if is_disc => "truehd",
        0x84 | 0xA1 if is_disc => "eac3",
        0x87 => "eac3",
        0x90 if is_disc => "hdmv_pgs_subtitle",
        0x92 if is_disc => "hdmv_text_subtitle",
        0x86 => "scte_35",
        0x05 | 0x0A..=0x0D | 0x14 => "sections",
        _ => match own {
            Some(b"AC-3") => "ac3",
            Some(b"EAC3") => "eac3",
            Some(b"HEVC") => "hevc",
            Some(b"Opus") => "opus",
            Some(b"DTS1" | b"DTS2" | b"DTS3") => "dts",
            Some(b"AV01") => "av1",
            Some(b"KLVA") => "klv",
            _ if has(0x6A) => "ac3",
            _ if has(0x7A) => "eac3",
            _ if has(0x7B) => "dts",
            _ if has(0x56) => "dvb_teletext",
            _ if has(0x59) => "dvb_subtitle",
            _ => "unknown",
        },
    }
}

impl Entry {
    fn form(&self) -> Form {
        match self.codec {
            "h264" => Form::Units(Codec::H264),
            "hevc" => Form::Units(Codec::Hevc),
            "mpeg1video" | "mpeg2video" => Form::Mpeg,
            "mp3" | "aac" | "ac3" | "eac3" => Form::Sound,
            "scte_35" | "sections" => Form::Sections,
            _ => Form::Packets,
        }
    }

    fn handler(&self) -> &'static [u8; 4] {
        match self.codec {
            "h264" | "hevc" | "mpeg1video" | "mpeg2video" | "mpeg4" | "jpeg2000" | "vvc" | "av1" => b"vide",
            "mp3" | "aac" | "aac_latm" | "ac3" | "eac3" | "dts" | "truehd" | "opus" | "pcm_bluray" => b"soun",
            "dvb_subtitle" | "dvb_teletext" | "hdmv_pgs_subtitle" | "hdmv_text_subtitle" => b"sbtl",
            _ => b"data",
        }
    }
}

/// The streams of a program, and the one with its clock, from its table (§2.4.4.8).
fn read_program(d: &[u8]) -> R<(usize, Vec<Entry>)> {
    let short = || invalid("the table of a program ends too early");
    let pid = |at: usize| Some((*d.get(at)? as usize & 0x1F) << 8 | *d.get(at + 1)? as usize);
    let length = |at: usize| Some((*d.get(at)? as usize & 15) << 8 | *d.get(at + 1)? as usize);
    let end = d.len().checked_sub(4).ok_or_else(short)?;
    let clock = pid(8).ok_or_else(short)?;
    let about = length(10).ok_or_else(short)?;
    let about = descriptors(d.get(12..12 + about).filter(|_| 12 + about <= end).ok_or_else(short)?);
    let registered = about.iter().find(|found| found.0 == 5).and_then(|found| found.1.get(..4));
    let (mut at, mut entries) = (12 + length(10).unwrap_or(0), Vec::new());
    while at < end {
        let (stream, more) = pid(at + 1).zip(length(at + 3)).filter(|(_, more)| at + 5 + more <= end).ok_or_else(short)?;
        let described = descriptors(&d[at + 5..at + 5 + more]);
        // The descriptor for languages, and those of teletext and of subtitles, which begin with one.
        let named = described.iter().find(|found| matches!(found.0, 0x0A | 0x56 | 0x59));
        let language = named.and_then(|found| std::str::from_utf8(found.1.get(..3)?).ok()).map_or(*b"und", language_code);
        entries.push(Entry { stream, kind: d[at], codec: codec(d[at], &described, registered), language });
        at += 5 + more;
    }
    Ok((clock, entries))
}

// ===================== Sound =====================

/// What the header of a frame of sound states.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Heard {
    pub codec: &'static str,
    /// Of the frame, with its header, and how much of it does not go into the movie.
    pub length: usize,
    pub skipped: usize,
    pub samples: u32,
    pub rate: u32,
    pub channels: u16,
    /// AudioSpecificConfig of AAC.
    pub config: [u8; 2],
    /// Whether the frame adds to the one in front of it.
    pub depends: bool,
}

/// kbit/s of AC-3, by half of `frmsizecod` (ETSI TS 102 366, table 4.13).
const AC3_RATES: [usize; 19] = [32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 448, 512, 576, 640];
/// A header is not longer than this.
pub(crate) const HEADER: usize = 9;

/// The frame that begins with `d`, which has at least [`HEADER`] bytes. `Ok(None)` if
/// none does.
pub(crate) fn read_frame(codec: &str, d: &[u8]) -> R<Option<Heard>> {
    let frame = Heard { codec: "", length: 0, skipped: 0, samples: 0, rate: 0, channels: 0, config: [0; 2], depends: false };
    let found = match codec {
        // ADTS: twelve bits of sync, and a layer of 0.
        "aac" if d[0] == 0xFF && d[1] & 0xF6 == 0xF0 => {
            let (object, rate, channels) = ((d[2] >> 6) + 1, d[2] >> 2 & 15, (d[2] & 1) << 2 | d[3] >> 6);
            let config = [object << 3 | rate >> 1, (rate & 1) << 7 | channels << 3];
            let length = (d[3] as usize & 3) << 11 | (d[4] as usize) << 3 | d[5] as usize >> 5;
            let skipped = if d[1] & 1 == 1 { 7 } else { 9 };
            if d[6] & 3 != 0 {
                return Err(not_supported("a frame of AAC consists of several blocks"));
            }
            if channels == 0 {
                return Err(not_supported("AAC states its channels inside the sound and not in the headers of the frames"));
            }
            let channels = if channels == 7 { 8 } else { channels as u16 };
            aac_frames(&config).filter(|_| length > skipped).map(|(rate, samples)| Heard {
                codec: "aac", length, skipped, samples, rate, channels, config, ..frame
            })
        }
        "mp3" => mpeg_audio::Header::read(d).map(|header| Heard {
            codec: header.codec(), length: header.length as usize, samples: header.samples(), rate: header.sample_rate,
            channels: header.channels as u16, ..frame
        }),
        "ac3" | "eac3" if d[..2] == [0x0B, 0x77] => match d[5] >> 3 {
            0..=8 => {
                let (rate, size) = (d[4] >> 6, d[4] as usize & 63);
                let words = AC3_RATES.get(size / 2).and_then(|&kbits| match rate {
                    0 => Some(2 * kbits),
                    1 => Some(kbits * 320 / 147 + size % 2),
                    2 => Some(3 * kbits),
                    _ => None,
                });
                let mode = d[6] >> 5;
                let skipped = [0, 0, 2, 2, 2, 4, 2, 4][mode as usize];
                let low = d[6] >> (4 - skipped) & 1;
                let channels = [2, 1, 2, 3, 3, 4, 4, 5][mode as usize] + low as u16;
                let rate = [48_000, 44_100, 32_000, 0][rate as usize];
                words.map(|words| Heard { codec: "ac3", length: 2 * words, samples: 1536, rate, channels, ..frame })
            }
            11..=16 => {
                let (kind, number, size) = (d[2] >> 6, d[2] >> 3 & 7, (d[2] as usize & 7) << 8 | d[3] as usize);
                let (rate, blocks, mode, low) = (d[4] >> 6, d[4] >> 4 & 3, d[4] >> 1 & 7, d[4] & 1);
                let (rate, blocks) = match rate {
                    3 => ([24_000, 22_050, 16_000, 0][blocks as usize], 6),
                    rate => ([48_000, 44_100, 32_000][rate as usize], [1, 2, 3, 6][blocks as usize]),
                };
                let channels = [2, 1, 2, 3, 3, 4, 4, 5][mode as usize] + low as u16;
                (kind < 3 && rate > 0).then_some(Heard {
                    codec: "eac3", length: 2 * (size + 1), samples: 256 * blocks, rate, channels, depends: kind == 1 || number > 0, ..frame
                })
            }
            _ => None,
        },
        _ => None,
    };
    Ok(found.filter(|frame| frame.length >= 7))
}

/// Whether another header of the same kind stands where the frame of AAC ends that `d`
/// begins with. `None` if that is behind the end of `d`.
pub(crate) fn adts_follows(d: &[u8]) -> Option<bool> {
    let length = (d[3] as usize & 3) << 11 | (d[4] as usize) << 3 | d[5] as usize >> 5;
    if length < 7 {
        return Some(false);
    }
    // One bit of the third byte has no meaning.
    let next = d.get(length..length + 3)?;
    Some(next[..2] == d[..2] && (next[2] ^ d[2]) & 0xFD == 0)
}

/// Finds the frames of a stream of sound.
struct Sound {
    codec: &'static str,
    first: Option<Heard>,
    /// The start of the stream, as far as its description needs it.
    start: Vec<u8>,
    frames: Vec<Frame>,
    /// Bytes in front of the first frame, and behind the last one.
    incomplete: [usize; 2],
}

impl Sound {
    fn read(&mut self, data: &[u8], base: u64, marks: &mut Marks, is_end: bool) -> R<usize> {
        let mut at = 0;
        loop {
            let rest = &data[at..];
            if rest.len() < HEADER {
                break;
            }
            let found = match read_frame(self.codec, rest) {
                // In front of the first frame, any bytes can look like one that is not supported.
                Err(e) if self.first.is_none() => match adts_follows(rest) {
                    Some(true) => return Err(e),
                    None if !is_end => break,
                    _ => None,
                },
                found => found?,
            };
            let Some(frame) = found else {
                if self.first.is_some() {
                    return Err(corrupt("invalid_bitstream", &format!("the {} sound of the stream is damaged {} bytes behind its start", self.codec, base + at as u64)));
                }
                (at, self.incomplete[0]) = (at + 1, self.incomplete[0] + 1);
                continue;
            };
            // Behind the first frame stands another one, or these bytes only look like one.
            // What the description needs reaches into it.
            let behind = rest.get(frame.length..frame.length + HEADER);
            if behind.is_none() && !is_end {
                break;
            }
            if self.first.is_none() {
                let follows = |d: &[u8]| matches!(read_frame(self.codec, d), Ok(Some(next)) if next.depends || next.rate == frame.rate);
                if frame.depends || frame.length > rest.len() || behind.is_some_and(|d| !follows(d)) {
                    (at, self.incomplete[0]) = (at + 1, self.incomplete[0] + 1);
                    continue;
                }
                self.first = Some(frame);
                self.start = rest[..rest.len().min(frame.length + HEADER)].to_vec();
            }
            if frame.length > rest.len() {
                break;
            }
            self.add(frame, base + at as u64, marks)?;
            at += frame.length;
        }
        if is_end {
            self.incomplete[1] = data.len() - at;
            at = data.len();
        }
        Ok(at)
    }

    fn add(&mut self, frame: Heard, at: u64, marks: &mut Marks) -> R<()> {
        let too_long = || not_supported("a frame of sound is too long");
        let size = u32::try_from(frame.length - frame.skipped).map_err(|_| too_long())?;
        if frame.depends {
            if let Some(last) = self.frames.last_mut() {
                last.size = last.size.checked_add(size).ok_or_else(too_long)?;
            }
            return Ok(());
        }
        let stream = |frame: &Heard| (frame.codec, frame.rate, frame.channels, frame.config);
        if self.first.as_ref().map(stream) != Some(stream(&frame)) {
            return Err(not_supported("the format of the sound changes within the stream"));
        }
        let time = marks.take(at).map(nanoseconds);
        let passed = self.frames.last().map(|last| last.time + last.samples as i64 * 1_000_000_000 / frame.rate as i64);
        let Some(time_or_guess) = time.or(passed) else { return Err(not_supported("the sound of the stream states no time at which it begins")) };
        self.frames.push(Frame {
            offset: at + frame.skipped as u64,
            size,
            time: time_or_guess,
            is_timed: time.is_some(),
            samples: frame.samples,
            duration: None,
            discarded: 0,
            is_sync: true,
        });
        Ok(())
    }
}

/// The frames of a stream that states no times, one behind the other: their sample entry, the
/// samples, and how many bytes in front of and behind them belong to none. `None` if there
/// is no frame.
pub(crate) fn frames_of(stream: &Input, codec: &'static str) -> R<Option<(Vec<u8>, Timed, [usize; 2])>> {
    let mut sound = Sound { codec, first: None, start: Vec::new(), frames: Vec::new(), incomplete: [0; 2] };
    let mut marks = Marks::default();
    marks.add(0, Some(0));
    let mut at = 0;
    loop {
        let data = stream.bytes(at, 1 << 20)?;
        let is_end = at + data.len() as u64 >= stream.length();
        at += sound.read(&data, at, &mut marks, is_end)? as u64;
        if is_end {
            break;
        }
    }
    let Some(first) = sound.first.filter(|_| !sound.frames.is_empty()) else { return Ok(None) };
    let timed = heard(&sound.frames, first.rate, 1, 0, false)?;
    Ok(Some((sound_entry(&first, &sound.start)?, timed, sound.incomplete)))
}

/// The sample entry for frames of sound, of which `first` is the first one. `start` begins
/// with that one and goes on behind its end.
pub(crate) fn sound_entry(first: &Heard, start: &[u8]) -> R<Vec<u8>> {
    let sound = |typ: &[u8; 4], config: &[u8]| new_entries::sound(typ, config, first.rate, first.channels, 16);
    match first.codec {
        "aac" => sound(b"mp4a", &new_entries::esds(0x40, true, &first.config)?),
        "ac3" => match new_entries::ac3(start)? {
            Some(config) => sound(b"ac-3", &config),
            None => unknown(first.codec, b"soun"),
        },
        "eac3" => match new_entries::eac3(start)? {
            Some((config, ..)) => sound(b"ec-3", &config),
            None => unknown(first.codec, b"soun"),
        },
        _ => sound(b"mp4a", &new_entries::esds(if first.rate < 32_000 { 0x69 } else { 0x6B }, true, &[])?),
    }
}

/// The sample entry of a stream that OMVA can name but not describe. Nothing can be made
/// of it, as it lacks what its decoder needs.
fn unknown(codec: &str, handler: &[u8; 4]) -> R<Vec<u8>> {
    let name = boxed(b"mkvc", codec.as_bytes())?;
    match handler {
        b"vide" => new_entries::pictures(b"mkv ", &name, &Default::default()),
        b"soun" => new_entries::sound(b"mkv ", &name, 1, 0, 0),
        _ => boxed(b"mkv ", &[&[0, 0, 0, 0, 0, 0, 0, 1], &name[..]].concat()),
    }
}

fn nanoseconds(ticks: i64) -> i64 {
    (ticks as i128 * 1_000_000_000).div_euclid(CLOCK as i128) as i64
}

// ===================== The streams =====================

enum Reader {
    Units(Units),
    Mpeg(Mpeg),
    Sound(Sound),
    /// The PES packets: where each begins, and its time.
    Packets(Vec<(u64, i64)>),
}

struct Stream {
    entry: Entry,
    strip: Strip,
    reader: Reader,
    marks: Marks,
    /// What was not read yet, and where it begins in the stream.
    data: Vec<u8>,
    base: u64,
    length: u64,
    index: Vec<Part>,
    /// How much of the present PES packet is missing. `None` if it does not say how long it is.
    missing: Option<usize>,
    /// Whether its last packet has bytes that only fill it.
    is_filled: bool,
}

impl Stream {
    fn new(entry: Entry) -> Stream {
        let reader = match entry.form() {
            Form::Units(codec) => Reader::Units(Units::new(codec)),
            Form::Mpeg => Reader::Mpeg(Mpeg::default()),
            Form::Sound => {
                let codec = entry.codec;
                Reader::Sound(Sound { codec, first: None, start: Vec::new(), frames: Vec::new(), incomplete: [0; 2] })
            }
            _ => Reader::Packets(Vec::new()),
        };
        let marks = Marks::default();
        Stream { entry, strip: Strip::default(), reader, marks, data: Vec::new(), base: 0, length: 0, index: Vec::new(), missing: None, is_filled: true }
    }

    fn name(&self) -> String {
        format!("PID {} ({})", self.entry.stream, self.entry.codec)
    }

    /// Whether nothing of it was seen.
    fn is_empty(&self) -> bool {
        self.length == 0
    }

    /// Take the payload of the packet at `at` in the file. `clock` is a time near it.
    fn take(&mut self, packet: &Packet, at: u64, next: u64, clock: &mut Option<i64>) -> R<()> {
        let damaged = |name: String, what: &str| invalid(format!("{name}, at byte {at} of the file: {what}"));
        if packet.is_start && self.missing.is_some_and(|missing| missing > 0) {
            return Err(damaged(self.name(), "a PES packet is shorter than it says"));
        }
        // A part of the stream can begin here, as reading it needs nothing in front of it.
        let is_place = packet.is_start || matches!(self.strip.state, State::Content);
        if is_place && self.index.last().is_none_or(|last| at - last.from >= STEP) {
            self.index.push(Part { start: self.length, from: at, to: next });
        }
        if let Some(part) = self.index.last_mut() {
            part.to = next;
        }
        let (pes, content) = self.strip.take(packet.is_start, packet.payload).map_err(|what| damaged(self.name(), what))?;
        if let Some(pes) = pes {
            // Times begin again after 26 hours.
            let time = pes.time.map(|time| clock.map_or(time, |near| near + distance(near.rem_euclid(TURN), time)));
            *clock = time.or(*clock);
            self.missing = pes.length;
            match &mut self.reader {
                // A packet without a time continues the one in front of it.
                Reader::Packets(packets) => packets.extend(time.map(|time| (self.length, time))),
                _ => self.marks.add(self.length, time),
            }
        }
        if let Some(missing) = &mut self.missing {
            match missing.checked_sub(content.len()) {
                Some(rest) => *missing = rest,
                // Some writers of pictures state a length that is too short for the field.
                None if matches!(self.reader, Reader::Units(_) | Reader::Mpeg(_)) => self.missing = None,
                None => return Err(damaged(self.name(), "a PES packet is longer than it says")),
            }
        }
        if content.is_empty() {
            return Ok(());
        }
        self.length += content.len() as u64;
        self.is_filled = packet.is_filled;
        if !matches!(self.reader, Reader::Packets(_)) {
            self.data.extend(content);
            if self.data.len() >= 1 << 16 {
                self.read(false)?;
            }
        }
        Ok(())
    }

    fn read(&mut self, is_end: bool) -> R<()> {
        let (data, base, marks) = (&self.data[..], self.base, &mut self.marks);
        let consumed = match &mut self.reader {
            Reader::Units(units) => units.read(data, base, marks, is_end),
            Reader::Mpeg(mpeg) => mpeg.read(data, base, marks, is_end),
            Reader::Sound(sound) => sound.read(data, base, marks, is_end),
            Reader::Packets(_) => Ok(data.len()),
        };
        let consumed = consumed.map_err(|e| PErr { message: format!("{}: {}", self.name(), e.message), ..e })?;
        self.data.drain(..consumed);
        self.base += consumed as u64;
        Ok(())
    }
}

// ===================== The file =====================

struct File {
    input: Input,
    layout: Layout,
    /// The PID of the table of each program, by its number.
    programs: BTreeMap<u16, usize>,
    /// The PID of its clock, and the time there when it was seen last.
    clocks: BTreeMap<usize, Option<i64>>,
    /// The streams in the order of the tables, and the program of each.
    streams: Vec<(u16, Stream)>,
    /// By PID: the number of its stream, and the tables.
    numbers: BTreeMap<usize, usize>,
    sections: BTreeMap<usize, Sections>,
    /// By PID.
    seen: Vec<Seen>,
    left_out: BTreeMap<String, usize>,
}

/// PIDs with tables that are the same in every stream (ETSI EN 300 468, §5.1.3).
fn table_name(stream: usize) -> &'static str {
    match stream {
        0x01 => "access to encrypted streams (CAT)",
        0x02 => "descriptions of the stream (TSDT)",
        0x10 => "the network (NIT)",
        0x11 => "names of the services (SDT)",
        0x12 => "the programme guide (EIT)",
        0x14 => "date and time (TDT)",
        0x1F => "the selection (SIT)",
        _ => "no table describes it",
    }
}

impl File {
    fn leave_out(&mut self, what: String) {
        *self.left_out.entry(what).or_default() += 1;
    }

    /// The programs of the file (§2.4.4.4).
    fn association(&mut self, d: &[u8]) {
        for entry in d.get(8..d.len().saturating_sub(4)).unwrap_or_default().chunks_exact(4) {
            let (number, stream) = ((entry[0] as u16) << 8 | entry[1] as u16, (entry[2] as usize & 0x1F) << 8 | entry[3] as usize);
            if number > 0 {
                self.programs.insert(number, stream);
                self.sections.entry(stream).or_default();
            }
        }
    }

    fn program(&mut self, d: &[u8]) -> R<()> {
        let number = (d.get(3).copied().unwrap_or(0) as u16) << 8 | d.get(4).copied().unwrap_or(0) as u16;
        if !self.programs.contains_key(&number) {
            return Ok(());
        }
        let (clock, entries) = read_program(d)?;
        self.clocks.entry(clock).or_default();
        for entry in entries {
            match self.numbers.get(&entry.stream) {
                Some(&known) => {
                    let known = &self.streams[known].1;
                    if (known.entry.kind, known.entry.codec) != (entry.kind, entry.codec) {
                        return Err(not_supported(format!("{} becomes {} within the file", known.name(), entry.codec)));
                    }
                }
                None => {
                    self.numbers.insert(entry.stream, self.streams.len());
                    let stream = Stream::new(entry);
                    if self.seen[stream.entry.stream].0.is_some() && stream.entry.form() != Form::Sections {
                        self.leave_out(format!("{}: what stands in front of the table that describes it", stream.name()));
                    }
                    self.streams.push((number, stream));
                }
            }
        }
        Ok(())
    }

    /// Take the sections that end in this packet. Only tables that are valid now count.
    fn table(&mut self, packet: &Packet, arrival: Arrival) -> R<()> {
        let Some(sections) = self.sections.get_mut(&packet.stream) else { return Ok(()) };
        if arrival == Arrival::Late {
            *sections = Sections::default();
        }
        if packet.is_scrambled {
            return Ok(());
        }
        for section in sections.take(packet.is_start, packet.payload)? {
            let is_current = section.get(5).is_some_and(|byte| byte & 1 == 1);
            match section[0] {
                0 if is_current && packet.stream == 0 => self.association(&section),
                2 if is_current => self.program(&section)?,
                _ => {}
            }
        }
        Ok(())
    }

    /// Call `each` with every packet and its place, until it returns false. Returns where
    /// the packets end.
    fn packets(&mut self, mut each: impl FnMut(&mut File, &[u8], u64) -> R<bool>) -> R<u64> {
        let (size, length) = (self.layout.size as u64, self.input.length());
        let mut at = 0;
        while length - at >= size {
            let count = ((length - at) / size).min(PACKETS as u64);
            let d = self.input.bytes(at, (count * size) as usize)?;
            for (number, d) in d.chunks_exact(size as usize).enumerate() {
                if !each(self, &d[self.layout.front..][..PACKET], at + number as u64 * size)? {
                    return Ok(at);
                }
            }
            at += count * size;
        }
        Ok(at)
    }

    fn scan(&mut self) -> R<u64> {
        self.sections.insert(0, Sections::default());
        // What stands in front of the first tables can only be understood with them.
        self.packets(|file, d, at| {
            let packet = Packet::read(d).map_err(|what| invalid(format!("byte {at} of the file: {what}")))?;
            if !packet.payload.is_empty() && file.sections.contains_key(&packet.stream) {
                let arrival = file.seen[packet.stream].take(&packet, d);
                if arrival != Arrival::Repeated {
                    file.table(&packet, arrival)?;
                }
            }
            Ok(file.streams.is_empty() || !file.programs.values().all(|stream| file.sections[stream].is_open) && at < 1 << 21)
        })?;
        if self.streams.is_empty() {
            return Err(corrupt("missing_required_box", "the file has no table that describes its streams (PMT)"));
        }
        self.sections.values_mut().for_each(|sections| *sections = Sections::default());

        self.seen.fill(Seen::default());
        // A time near the packet, to which the times with 33 bits are completed.
        let mut near = None;
        let size = self.layout.size as u64;
        let end = self.packets(|file, d, at| {
            let packet = Packet::read(d).map_err(|what| invalid(format!("byte {at} of the file: {what}")))?;
            if packet.stream == 0x1FFF {
                return Ok(true);
            }
            if let (Some(now), Some(before)) = (packet.clock, file.clocks.get_mut(&packet.stream)) {
                let passed = before.replace(now).map_or(0, |before| distance(before, now));
                if passed < 0 || packet.is_discontinuous && passed > CLOCK as i64 {
                    let message = format!("the clock of the stream jumps at byte {at} of the file, as in recordings that were put one behind the other");
                    return Err(not_supported(message));
                }
            }
            if packet.payload.is_empty() {
                return Ok(true);
            }
            let arrival = file.seen[packet.stream].take(&packet, d);
            if arrival == Arrival::Repeated {
                return Ok(true);
            }
            if file.sections.contains_key(&packet.stream) {
                file.table(&packet, arrival)?;
                return Ok(true);
            }
            let Some(&number) = file.numbers.get(&packet.stream) else { return Ok(true) };
            let stream = &mut file.streams[number].1;
            if stream.entry.form() == Form::Sections {
                return Ok(true);
            }
            if packet.is_scrambled {
                return Err(unsupported("unsupported_combination", &format!("{} is encrypted", stream.name())));
            }
            if arrival == Arrival::Late && !stream.is_empty() {
                return Err(corrupt("truncated", &format!("{}: packets are missing in front of byte {at} of the file", stream.name())));
            }
            stream.take(&packet, at, at + size, &mut near)?;
            Ok(true)
        })?;
        let used: Vec<usize> = (0..self.seen.len()).filter(|&stream| self.seen[stream].0.is_some()).collect();
        for stream in used {
            let is_known = self.numbers.get(&stream).is_some_and(|&number| self.streams[number].1.entry.form() != Form::Sections);
            if is_known || stream == 0 || self.programs.values().any(|&table| table == stream) {
                continue;
            }
            let what = self.numbers.get(&stream).map_or(table_name(stream), |&number| self.streams[number].1.entry.codec);
            self.leave_out(format!("PID {stream}: {what}"));
        }
        Ok(end)
    }
}

/// A stream as a track, in which nothing is placed yet.
struct Made {
    entry: Entry,
    content: Input,
    sample_entry: Vec<u8>,
    timed: Timed,
    size: (f64, f64),
    groups: Vec<u8>,
}

/// The samples of pictures, or of other things that each last until the next one.
fn lasting(pictures: &[(u64, u32, i64, bool)], last: Option<i64>, hidden: Option<i64>) -> R<Timed> {
    let times: Vec<i64> = pictures.iter().map(|picture| picture.2).collect();
    let mut order: Vec<usize> = (0..times.len()).collect();
    order.sort_by_key(|&index| times[index]);
    let begins = |number: usize| times[order[number]];
    let before = order.len().checked_sub(2).map(|number| begins(number + 1) - begins(number));
    let length = last.or(before).filter(|&length| length > 0).unwrap_or(1);
    let place = |number: usize| (pictures[number].0, pictures[number].1, pictures[number].3);
    let (samples, delay) = foreign::in_order(place, &times, &order, length)?;
    let front = hidden.map_or(0, |time| time - begins(0)).clamp(0, samples.length());
    let played = Played { start: begins(0) + front, media: delay + front, length: (samples.length() - front).max(1) };
    Ok(Timed { timescale: CLOCK, samples, played: vec![played] })
}

/// A stream as a track, or `None` if there is nothing in it.
fn make(mut stream: Stream, file: &Input, layout: Layout, left_out: &mut Vec<String>) -> R<Option<Made>> {
    if stream.is_empty() {
        left_out.push(format!("{}: nothing of it is in the file", stream.name()));
        return Ok(None);
    }
    stream.read(true)?;
    let name = stream.name();
    let named = |e: PErr| PErr { message: format!("{name}: {}", e.message), ..e };
    // A PES packet with pictures need not say how long it is. If nothing fills its last
    // packet, more of it followed, save for the one in 184 that fits.
    let is_cut = stream.missing.map_or(!stream.is_filled, |missing| missing > 0);
    let Stream { entry, reader, length, index, .. } = stream;
    let bytes = Arc::new(Elementary { file: file.clone(), layout, stream: entry.stream, length, index, recent: Mutex::default() });
    let handler = entry.handler();
    let (mut content, mut groups, mut size) = (Input::made(bytes.clone()), Vec::new(), (0.0, 0.0));
    let (sample_entry, timed) = match reader {
        Reader::Units(_) | Reader::Mpeg(_) => {
            let video = match reader {
                Reader::Units(units) => units.finish(),
                Reader::Mpeg(mpeg) => mpeg.finish(),
                _ => unreachable!(),
            };
            let Video { entry, size: shown, mut pictures, mut last, usual, hidden, arranged, left_out: more } = video.map_err(named)?;
            left_out.extend(more.into_iter().map(|what| format!("{name}: {what}")));
            if is_cut && pictures.len() <= 1 {
                left_out.push(format!("{name}: its only picture, as the file ends within it"));
                return Ok(None);
            }
            if is_cut {
                pictures.pop();
                last = None;
                left_out.push(format!("{name}: the last picture, as the file ends within it"));
            }
            if pictures.len() == 1 {
                last = Some(last.or(usual).ok_or_else(|| named(not_supported("the stream has one picture and does not state for how long it is shown")))?);
            }
            if let Some(arranged) = arranged {
                content = Input::made(Arc::new(arranged.of(bytes)));
            }
            size = shown;
            let pictures: Vec<_> = pictures.iter().map(|p| (p.offset, p.size, p.time, p.sync)).collect();
            (entry, lasting(&pictures, last, hidden).map_err(named)?)
        }
        Reader::Sound(sound) => {
            let Some(first) = sound.first.filter(|_| !sound.frames.is_empty()) else {
                left_out.push(format!("{name}: no frame of sound was found in it"));
                return Ok(None);
            };
            for (count, place) in sound.incomplete.into_iter().zip(["in front of the first frame", "behind the last whole frame"]) {
                if count > 0 {
                    left_out.push(format!("{name}: {count} bytes {place}"));
                }
            }
            // Times are rounded to a tick.
            let timed = heard(&sound.frames, first.rate, 1_000_000_000 / CLOCK as u64, 0, false)?;
            // A decoder needs the frame in front of each.
            if first.codec == "aac" {
                groups = foreign::roll(timed.samples.count() as u32, 1)?;
            }
            (sound_entry(&first, &sound.start)?, timed)
        }
        Reader::Packets(packets) => {
            if packets.is_empty() {
                left_out.push(format!("{name}: it states no times"));
                return Ok(None);
            }
            let ends = packets.iter().skip(1).map(|packet| packet.0).chain([length]);
            let samples = packets.iter().zip(ends).map(|(&(at, time), end)| {
                let size = u32::try_from(end - at).map_err(|_| not_supported(format!("{name}: a packet is too long")))?;
                Ok((at, size, time, true))
            });
            (unknown(entry.codec, handler)?, lasting(&samples.collect::<R<Vec<_>>>()?, None, None).map_err(named)?)
        }
    };
    Ok(Some(Made { entry, content, sample_entry, timed, size, groups }))
}

/// Read a transport stream as a movie.
pub fn read(input: Input) -> R<(Input, Foreign)> {
    let layout = layout(&input)?.ok_or_else(|| not_supported("the file is no transport stream"))?;
    let mut file = File {
        input: input.clone(),
        layout,
        programs: BTreeMap::new(),
        clocks: BTreeMap::new(),
        streams: Vec::new(),
        numbers: BTreeMap::new(),
        sections: BTreeMap::new(),
        seen: vec![Seen::default(); 8192],
        left_out: BTreeMap::new(),
    };
    let end = file.scan()?;
    // A recording of one program often keeps the table with all of them.
    let mut present: Vec<u16> = file.streams.iter().filter(|stream| !stream.1.is_empty()).map(|stream| stream.0).collect();
    present.sort_unstable();
    present.dedup();
    if present.len() > 1 {
        let message = format!("the file contains {} programs, each with its own clock: {present:?}", present.len());
        return Err(not_supported(message));
    }
    let mut left_out: Vec<String> = file.left_out.into_keys().collect();
    let mut made = Vec::new();
    for (program, stream) in file.streams {
        if (present.is_empty() || present == [program]) && stream.entry.form() != Form::Sections {
            made.extend(make(stream, &input, layout, &mut left_out)?);
        }
    }

    let chosen = |handler: &[u8; 4]| made.iter().position(|made| made.entry.handler() == handler);
    let (picture, sound) = (chosen(b"vide"), chosen(b"soun"));
    let (mut parts, mut at, mut tracks) = (Vec::new(), 0, Vec::new());
    for (number, made) in made.into_iter().enumerate() {
        let Made { entry, content, sample_entry, timed, size, groups } = made;
        let Timed { timescale, mut samples, played } = timed;
        let chunks = samples.chunks().iter().map(|chunk| crate::movie::Chunk { offset: at + chunk.offset, ..*chunk });
        samples.place(chunks.collect());
        at += content.length();
        parts.push(content);
        let handler = entry.handler();
        tracks.push(ForeignTrack {
            handler: *handler,
            entry: sample_entry,
            timescale,
            samples,
            played,
            size,
            matrix: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            language: entry.language,
            language_tag: None,
            name: String::new(),
            is_enabled: match handler {
                b"vide" => picture == Some(number),
                b"soun" => sound == Some(number),
                _ => false,
            },
            groups,
        });
    }
    foreign::begin_at_zero(&mut tracks, CLOCK);
    let (movie, _) = foreign::movie(Input::joined(parts), tracks, Facts::default())?;
    Ok((movie, Foreign { format: "mpegts", size: input.length(), unrecognized: input.length() - end, left_out }))
}

#[cfg(test)]
#[path = "transport_tests.rs"]
mod tests;
