//! MPEG audio (MP1, MP2, MP3): the header of a frame, the tags around the
//! audio, and which frames of a file belong to it. The rules are those of the
//! probe specification, §6.

use crate::input::Source;
use crate::{corrupt, R};
use std::ops::Range;

/// The bit rates in kbit/s by index, of MPEG1 layers I to III and of MPEG2
/// layer I and layers II and III.
const BIT_RATES: [[u32; 5]; 14] = [
    [32, 32, 32, 32, 8],
    [64, 48, 40, 48, 16],
    [96, 56, 48, 56, 24],
    [128, 64, 56, 64, 32],
    [160, 80, 64, 80, 40],
    [192, 96, 80, 96, 48],
    [224, 112, 96, 112, 56],
    [256, 128, 112, 128, 64],
    [288, 160, 128, 144, 80],
    [320, 192, 160, 160, 96],
    [352, 224, 192, 176, 112],
    [384, 256, 224, 192, 128],
    [416, 320, 256, 224, 144],
    [448, 384, 320, 256, 160],
];

/// How far the output of a decoder of layer III lags behind, in samples.
const DECODER_DELAY: u64 = 529;

/// The audio has to start within this many bytes.
const SEARCHED: u64 = 65536;

/// The bytes of which at least this many are at hand. A chain of three frames
/// needs fewer: a frame has at most 2881 bytes.
const LOOK_AHEAD: u64 = 9000;

/// What the four bytes at the start of a frame state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Header {
    /// Half the sample rate of MPEG1, or a quarter: 1, 2 or 4.
    divisor: u32,
    pub layer: u8,
    /// In bit/s.
    pub bit_rate: u32,
    pub sample_rate: u32,
    pub channels: u8,
    /// The length of the frame in bytes, with the header.
    pub length: u32,
}

impl Header {
    /// Read the header at the start of `d`. `None` if there is none.
    pub fn read(d: &[u8]) -> Option<Header> {
        let &[0xFF, b, c, d, ..] = d else { return None };
        let divisor = match b >> 3 & 3 {
            _ if b >> 5 != 7 => return None,
            0 => 4,
            2 => 2,
            3 => 1,
            _ => return None,
        };
        let layer = 4 - (b >> 1 & 3);
        let index = (c >> 4) as usize;
        if layer == 4 || index == 0 || index == 15 || c >> 2 & 3 == 3 {
            return None;
        }
        let column = if divisor == 1 { layer as usize - 1 } else { 3 + (layer > 1) as usize };
        let bit_rate = BIT_RATES[index - 1][column] * 1000;
        let sample_rate = [44100, 48000, 32000][(c >> 2 & 3) as usize] / divisor;
        let padding = (c >> 1 & 1) as u32;
        let length = match layer {
            1 => (12 * bit_rate / sample_rate + padding) * 4,
            3 if divisor > 1 => 72 * bit_rate / sample_rate + padding,
            _ => 144 * bit_rate / sample_rate + padding,
        };
        let channels = if d >> 6 == 3 { 1 } else { 2 };
        Some(Header { divisor, layer, bit_rate, sample_rate, channels, length })
    }

    /// The number of samples per channel in the frame.
    pub fn samples(&self) -> u32 {
        match self.layer {
            1 => 384,
            3 if self.divisor > 1 => 576,
            _ => 1152,
        }
    }

    pub fn codec(&self) -> &'static str {
        ["mp1", "mp2", "mp3"][self.layer as usize - 1]
    }

    /// Whether both frames can belong to one stream.
    pub fn matches(&self, other: &Header) -> bool {
        let stream = |h: &Header| (h.divisor, h.layer, h.sample_rate, h.channels);
        stream(self) == stream(other)
    }
}

/// What a tag frame states about the frames behind it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Info {
    pub frames: Option<u32>,
    /// The samples that the encoder has put in front of the sound and behind
    /// it.
    pub delay_and_padding: Option<(u32, u32)>,
}

/// Read the first frame of a stream as a tag frame. `None` if it holds audio.
fn read_info(frame: &[u8], header: &Header) -> Option<Info> {
    let word = |at: usize| Some(u32::from_be_bytes(frame.get(at..at + 4)?.try_into().ok()?));
    if header.layer != 3 {
        return None;
    }
    if frame.get(36..40) == Some(b"VBRI") {
        return Some(Info::default());
    }
    let side_information = match (header.divisor, header.channels) {
        (1, 1) => 17,
        (1, _) => 32,
        (_, 1) => 9,
        _ => 17,
    };
    let tag = 4 + side_information;
    if !matches!(frame.get(tag..tag + 4), Some(b"Xing" | b"Info")) {
        return None;
    }
    let flags = word(tag + 4)?;
    // A program that is stopped leaves the 0 with which it has begun.
    let frames = if flags & 1 == 1 { Some(word(tag + 8)?).filter(|&n| n > 0) } else { None };
    let fields = [(1, 4), (2, 4), (4, 100), (8, 4)].iter().map(|&(flag, size)| if flags & flag != 0 { size } else { 0 });
    let encoder = frame.get(tag + 8 + fields.sum::<usize>()..).filter(|e| e.len() >= 24);
    let stated = encoder.filter(|e| [b"LAME", b"Lavf", b"Lavc"].iter().any(|name| e.starts_with(*name)));
    let delay_and_padding = stated.map(|e| {
        let [a, b, c] = [e[21], e[22], e[23]].map(u32::from);
        (a << 4 | b >> 4, (b & 15) << 8 | c)
    });
    Some(Info { frames, delay_and_padding })
}

/// What a file has in the place of sound.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Damage {
    /// The file ends inside a frame.
    Cut,
    /// Bytes that belong to nothing lie between two frames.
    Unknown,
    /// Here begins a stream with this header.
    Other(Header),
}

/// The audio of a file.
#[derive(Debug, Clone, PartialEq)]
pub struct Stream {
    /// The header of the first frame.
    pub header: Header,
    pub frames: u64,
    pub frame_bytes: u64,
    /// The bit rate of the frames, if it is the same for all.
    pub bit_rate: Option<u32>,
    pub info: Option<Info>,
    /// The bytes that are neither in a frame of the stream nor in a tag nor
    /// padding.
    pub unrecognized: u64,
    /// The first place at which the sound is not whole: its position, and the
    /// number of frames in front of it.
    pub damage: Option<(Damage, u64, u64)>,
}

impl Stream {
    /// What is sound of the output of a decoder, in samples: the frames that
    /// the tag counts without their delay and padding, and all that was
    /// appended to them.
    pub fn parts(&self) -> [Range<u64>; 2] {
        let size = self.header.samples() as u64;
        let all = self.frames * size;
        let Some((delay, padding)) = self.info.and_then(|info| info.delay_and_padding) else {
            return [0..all, all..all];
        };
        let stated = self.info.and_then(|info| info.frames);
        let counted = stated.map_or(all, |frames| frames as u64 * size);
        let last = counted.min(all);
        let start = (delay as u64 + DECODER_DELAY).min(last);
        let end = (counted + DECODER_DELAY).saturating_sub(padding as u64);
        [start..end.clamp(start, last), last..all]
    }

    /// The number of samples per channel that a decoder is to return.
    pub fn samples(&self) -> u64 {
        self.parts().iter().map(|part| part.end - part.start).sum()
    }

    /// How many of the stated frames the file does not have. `None` if it
    /// states no number.
    pub fn missing_frames(&self) -> Option<u64> {
        Some((self.info?.frames? as u64).saturating_sub(self.frames))
    }
}

/// Reads a source in blocks. What lies far ahead is read alone, so that the
/// time grows with the length of the source, whatever it contains.
struct Reader<'a, S: Source + ?Sized> {
    source: &'a S,
    /// The end of the audio.
    end: u64,
    at: u64,
    block: Vec<u8>,
}

impl<S: Source + ?Sized> Reader<'_, S> {
    /// Have the bytes from `at` on at hand.
    fn go_to(&mut self, at: u64) -> R<()> {
        let have = self.at + self.block.len() as u64;
        if at < self.at || (at + LOOK_AHEAD).min(self.end) > have {
            self.at = at;
            self.block = self.source.bytes(at, 1 << 18)?;
        }
        Ok(())
    }

    /// The `N` bytes from `at` on. `None` if the audio ends before.
    fn get<const N: usize>(&self, at: u64) -> R<Option<[u8; N]>> {
        if at + N as u64 > self.end {
            return Ok(None);
        }
        let near = at.checked_sub(self.at).and_then(|from| self.block.get(from as usize..from as usize + N));
        let mut bytes = [0; N];
        match near {
            Some(near) => bytes.copy_from_slice(near),
            None => self.source.read_at(at, &mut bytes)?,
        }
        Ok(Some(bytes))
    }

    fn header(&self, at: u64) -> R<Option<Header>> {
        Ok(self.get::<4>(at)?.and_then(|d| Header::read(&d)))
    }

    /// The header at `at`, if a reliable chain of frames starts there.
    /// `enough` complete frames are enough at the end of the audio.
    fn chain(&self, at: u64, enough: u32) -> R<Option<Header>> {
        let Some(first) = self.header(at)? else { return Ok(None) };
        let mut next = at + first.length as u64;
        for complete in 1..3 {
            if next >= self.end {
                let complete = complete - (next > self.end) as u32;
                return Ok(Some(first).filter(|_| complete >= enough));
            }
            match self.header(next)?.filter(|h| h.matches(&first)) {
                Some(header) => next += header.length as u64,
                None => return Ok(None),
            }
        }
        Ok(Some(first))
    }

    /// Where the tag that starts at `at` ends. `None` if there is none.
    fn tag(&self, at: u64) -> R<Option<u64>> {
        let end = match self.get::<3>(at)? {
            Some([b'I', b'D', b'3']) => self.get::<10>(at)?.and_then(|d| read_id3v2(&d, b"ID3")).map(|size| at + size),
            Some([b'T', b'A', b'G']) => Some(at + 128),
            Some([b'A', b'P', b'E']) => {
                let header = self.get::<32>(at)?.and_then(|d| read_ape(&d));
                header.filter(|ape| ape.is_header).map(|ape| at + 32 + ape.size)
            }
            _ => None,
        };
        Ok(end.filter(|&end| end <= self.end))
    }

    /// Where the tag begins that ends at the end of the audio.
    fn tag_at_end(&self, start: u64) -> R<Option<u64>> {
        let back = |size: u64| self.end.checked_sub(size).filter(|&at| at >= start);
        let begins = |at: Option<u64>, name: &[u8]| -> R<bool> {
            let Some(at) = at else { return Ok(false) };
            Ok(self.source.bytes(at, name.len())? == name)
        };
        if begins(back(128), b"TAG")? {
            return Ok(back(128));
        }
        if let Some(d) = back(32).map(|at| self.get::<32>(at)).transpose()?.flatten() {
            if let Some(ape) = read_ape(&d).filter(|ape| !ape.is_header) {
                return Ok(back(ape.size + if ape.has_header { 32 } else { 0 }));
            }
        }
        let footer = back(10).map(|at| self.get::<10>(at)).transpose()?.flatten();
        Ok(footer.and_then(|d| read_id3v2(&d, b"3DI")).and_then(back))
    }

    /// Where the tags end that follow each other from `at` on.
    fn tags(&self, mut at: u64) -> R<u64> {
        while let Some(end) = self.tag(at)? {
            at = end;
        }
        Ok(at)
    }
}

/// The length of an ID3v2 tag by its header, or by its footer.
fn read_id3v2(d: &[u8; 10], name: &[u8; 3]) -> Option<u64> {
    let is_valid = d.starts_with(name) && d[3] < 0xFF && d[4] < 0xFF && d[6..].iter().all(|&b| b < 0x80);
    let size = d[6..].iter().fold(0, |size, &b| size << 7 | b as u64);
    is_valid.then_some(size + if d[5] & 0x10 == 0 { 10 } else { 20 })
}

struct Ape {
    /// The number of bytes of the items and the footer.
    size: u64,
    has_header: bool,
    /// Whether this is the header and not the footer.
    is_header: bool,
}

fn read_ape(d: &[u8; 32]) -> Option<Ape> {
    let word = |at: usize| u32::from_le_bytes([d[at], d[at + 1], d[at + 2], d[at + 3]]);
    let (size, flags) = (word(12) as u64, word(20));
    let ape = Ape { size, has_header: flags >> 31 == 1, is_header: flags >> 29 & 1 == 1 };
    Some(ape).filter(|_| d.starts_with(b"APETAGEX") && size >= 32)
}

/// Where the ID3v2 and APE tags at the start of `source` end.
pub fn behind_tags<S: Source + ?Sized>(source: &S) -> R<u64> {
    tags_end(source, 0)
}

/// Where the tags end that follow each other from `at` on. `at` if there are none.
pub fn tags_end<S: Source + ?Sized>(source: &S, at: u64) -> R<u64> {
    Reader { source, end: source.length(), at: 0, block: Vec::new() }.tags(at)
}

/// What a file holds at one position.
enum Part {
    Frame(Header),
    /// A frame of another stream.
    Other(Header),
    /// The length of a tag.
    Tag(u64),
    /// A frame that the end of the audio cuts off.
    Cut,
    Unknown,
}

impl<S: Source + ?Sized> Reader<'_, S> {
    /// What starts at `at`. `streams` are the headers of the stream and of
    /// the last other one. Where a frame or tag has ended (`follows`), a single
    /// header is enough. Anywhere else a few bytes can look like one by chance,
    /// and what comes behind them has to fit.
    fn part(&self, at: u64, follows: bool, streams: [&Header; 2]) -> R<Part> {
        let first = match self.get::<1>(at)? {
            Some([first]) => first,
            None => return Ok(Part::Unknown),
        };
        if first == 0xFF {
            let header = match follows {
                true => self.header(at)?.filter(|h| streams.iter().any(|s| s.matches(h))),
                false => None,
            };
            return Ok(match header.map_or_else(|| self.chain(at, 2), |h| Ok(Some(h)))? {
                Some(h) if !h.matches(streams[0]) => Part::Other(h),
                Some(h) if at + h.length as u64 <= self.end => Part::Frame(h),
                Some(_) => Part::Cut,
                None => Part::Unknown,
            });
        }
        let Some(end) = self.tag(at)? else { return Ok(Part::Unknown) };
        let is_tag = follows || end == self.end || self.tag(end)?.is_some() || self.chain(end, 2)?.is_some();
        Ok(if is_tag { Part::Tag(end - at) } else { Part::Unknown })
    }
}

/// Bytes without a meaning. A row of zeros is padding and does not count.
struct Gap {
    start: u64,
    is_empty: bool,
}

impl Gap {
    fn length(&self, end: u64) -> u64 {
        if self.is_empty { 0 } else { end - self.start }
    }
}

/// Find the audio in `source`. `each` is called for every frame of it, with
/// its position and its bytes. Returns `None` if this is no file of MPEG audio.
/// The streams that it returns have at least one frame.
pub fn scan<S: Source + ?Sized>(
    source: &S,
    mut each: impl FnMut(u64, &Header, &[u8]) -> R<()>,
) -> R<Option<Stream>> {
    let mut reader = Reader { source, end: source.length(), at: 0, block: Vec::new() };
    let start = reader.tags(0)?;
    while let Some(end) = reader.tag_at_end(start)? {
        reader.end = end;
    }
    let end = reader.end;

    let (mut at, mut gap) = (start, Gap { start, is_empty: true });
    let first = loop {
        if at == end || at == start + SEARCHED {
            return Ok(None);
        }
        reader.go_to(at)?;
        if let Some(header) = reader.chain(at, if at == start { 1 } else { 2 })? {
            break header;
        }
        gap.is_empty &= reader.get(at)? == Some([0]);
        at += 1;
    };

    let info = read_info(&source.bytes(at, first.length as usize)?, &first);
    let mut stream =
        Stream { header: first, frames: 0, frame_bytes: 0, bit_rate: None, info, unrecognized: 0, damage: None };
    let (mut lost, mut others, mut other) = (gap.length(at), 0, first);
    // More that has no meaning than audio: this is something else.
    let is_noise = |lost: u64| lost * 2 > end - start;
    if stream.info.is_some() {
        at += first.length as u64;
    }
    gap = Gap { start: at, is_empty: true };
    // Where the first bytes behind the last frame are that belong to nothing.
    let mut unknown = None;
    while at < end {
        reader.go_to(at)?;
        let part = reader.part(at, at == gap.start, [&first, &other])?;
        let damage = match part {
            Part::Frame(_) if stream.frames > 0 => unknown.take().map(|at| (Damage::Unknown, at)),
            Part::Other(header) => Some((Damage::Other(header), at)),
            Part::Cut => Some((Damage::Cut, at)),
            _ => None,
        };
        if stream.damage.is_none() {
            stream.damage = damage.map(|(damage, at)| (damage, at, stream.frames));
        }
        let length = match part {
            Part::Frame(header) => {
                let is_same = stream.frames == 0 || stream.bit_rate == Some(header.bit_rate);
                stream.bit_rate = is_same.then_some(header.bit_rate);
                stream.frames += 1;
                stream.frame_bytes += header.length as u64;
                let from = (at - reader.at) as usize;
                each(at, &header, &reader.block[from..from + header.length as usize])?;
                header.length as u64
            }
            Part::Other(header) => {
                other = header;
                let length = (header.length as u64).min(end - at);
                others += length;
                length
            }
            Part::Tag(length) => length,
            Part::Unknown | Part::Cut => {
                unknown.get_or_insert(at);
                gap.is_empty &= reader.get(at)? == Some([0]);
                at += 1;
                if is_noise(lost + gap.length(at)) {
                    return Ok(None);
                }
                continue;
            }
        };
        lost += gap.length(at);
        at += length;
        gap = Gap { start: at, is_empty: true };
    }
    lost += gap.length(end);
    if is_noise(lost) {
        return Ok(None);
    }
    if stream.frames == 0 {
        return Err(corrupt("no_audio_frames", "the file has a frame with information about the audio, but no audio"));
    }
    stream.unrecognized = lost + others;
    Ok(Some(stream))
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// All 2³² headers.
    #[kani::proof]
    fn a_header_states_a_frame() {
        let bytes: [u8; 4] = kani::any();
        if let Some(h) = Header::read(&bytes) {
            let rates = [44100, 48000, 32000];
            assert!(rates.contains(&h.sample_rate) || rates.contains(&(2 * h.sample_rate)) || rates.contains(&(4 * h.sample_rate)));
            assert!(matches!(h.channels, 1 | 2) && h.bit_rate >= 8000 && h.bit_rate <= 448_000);
            assert!(h.length >= 4 && h.length <= 2881);
            assert!(3 * h.length as u64 + 4 <= LOOK_AHEAD);
            let _ = (h.samples(), h.codec());
        }
    }

    /// A limit that is one byte too low does not go unnoticed.
    #[kani::proof]
    #[kani::should_panic]
    fn a_wrong_limit_is_found() {
        let bytes: [u8; 4] = kani::any();
        assert!(Header::read(&bytes).map_or(true, |h| h.length <= 2880));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Layer III of MPEG1 with 128 kbit/s, stereo: 417 bytes at 44.1 kHz and
    /// 384 at 48 kHz.
    const FRAME: [u8; 4] = [0xFF, 0xFB, 0x90, 0];
    const OTHER: [u8; 4] = [0xFF, 0xFB, 0x94, 0];

    fn frame(header: [u8; 4]) -> Vec<u8> {
        let length = Header::read(&header).unwrap().length as usize;
        [&header[..], &vec![0x55; length - 4]].concat()
    }

    fn frames(count: usize) -> Vec<u8> {
        frame(FRAME).repeat(count)
    }

    fn id3(size: u8, flags: u8) -> Vec<u8> {
        [&[b'I', b'D', b'3', 4, 0, flags, 0, 0, 0, size], &vec![0x55; size as usize][..]].concat()
    }

    /// A tag with a footer, by which it can be found from its end.
    fn id3_with_footer(size: u8) -> Vec<u8> {
        let mut footer = id3(size, 0x10)[..10].to_vec();
        footer[..3].copy_from_slice(b"3DI");
        [id3(size, 0x10), footer].concat()
    }

    fn ape(has_header: bool) -> Vec<u8> {
        let item = [7; 40];
        let end = |kind: u32| {
            let words = [2000, item.len() as u32 + 32, 1, (has_header as u32) << 31 | kind << 29, 0, 0];
            [b"APETAGEX".to_vec(), words.map(u32::to_le_bytes).concat()].concat()
        };
        [if has_header { end(1) } else { vec![] }, item.to_vec(), end(0)].concat()
    }

    fn id3v1() -> Vec<u8> {
        [&b"TAG"[..], &[b' '; 125]].concat()
    }

    /// The number of frames and of unrecognized bytes.
    fn found(parts: &[Vec<u8>]) -> Option<(u64, u64)> {
        scan(&parts.concat()[..], |_, _, _| Ok(())).unwrap().map(|s| (s.frames, s.unrecognized))
    }

    #[test]
    fn a_header_states_the_length_of_its_frame() {
        for (header, codec, sample_rate, channels, samples, bit_rate, length) in [
            ([0xFF, 0xFB, 0x90, 0x00], "mp3", 44100, 2, 1152, 128_000, 417),
            ([0xFF, 0xFA, 0x92, 0xC0], "mp3", 44100, 1, 1152, 128_000, 418),
            ([0xFF, 0xFB, 0xE8, 0x40], "mp3", 32000, 2, 1152, 320_000, 1440),
            ([0xFF, 0xF3, 0x80, 0xC4], "mp3", 22050, 1, 576, 64_000, 208),
            ([0xFF, 0xE3, 0x18, 0xC4], "mp3", 8000, 1, 576, 8_000, 72),
            ([0xFF, 0xFD, 0xA0, 0x00], "mp2", 44100, 2, 1152, 192_000, 626),
            ([0xFF, 0xF5, 0x80, 0x00], "mp2", 22050, 2, 1152, 64_000, 417),
            ([0xFF, 0xFF, 0xC0, 0x00], "mp1", 44100, 2, 384, 384_000, 416),
            ([0xFF, 0xFF, 0xC2, 0x00], "mp1", 44100, 2, 384, 384_000, 420),
            ([0xFF, 0xF7, 0xC4, 0x00], "mp1", 24000, 2, 384, 192_000, 384),
        ] {
            let h = Header::read(&header).unwrap();
            assert_eq!((h.codec(), h.sample_rate, h.channels), (codec, sample_rate, channels), "{header:x?}");
            assert_eq!((h.samples(), h.bit_rate, h.length), (samples, bit_rate, length), "{header:x?}");
        }
        // No sync word, a version and a layer that do not exist (ADTS has this
        // layer), free format, and values without a meaning.
        for header in [[0xFF, 0xDB, 0x90], [0xFF, 0xEB, 0x90], [0xFF, 0xF9, 0x90], [0xFF, 0xFB, 0x00], [0xFF, 0xFB, 0xF0], [0xFF, 0xFB, 0x9C]] {
            assert_eq!(Header::read(&[&header[..], &[0]].concat()), None, "{header:x?}");
        }
        assert_eq!(Header::read(&[0xFF, 0xFB, 0x90]), None);
    }

    #[test]
    fn every_complete_frame_counts() {
        let mut at = Vec::new();
        let (small, large) = (frame(FRAME), frame([0xFF, 0xFB, 0xA2, 0]));
        let mixed = [&small[..], &large, &small, &small[..100]].concat();
        let stream = scan(&mixed[..], |position, header, frame| {
            assert_eq!(frame, &mixed[position as usize..][..header.length as usize]);
            at.push(position);
            Ok(())
        });
        let stream = stream.unwrap().unwrap();
        assert_eq!((at, stream.frames, stream.unrecognized), (vec![0, 417, 940], 3, 100));
        assert_eq!((stream.samples(), stream.frame_bytes, stream.bit_rate), (3456, 1357, None));
        assert_eq!((stream.missing_frames(), stream.info), (None, None));
        let same = scan(&frames(2)[..], |_, _, _| Ok(())).unwrap().unwrap();
        assert_eq!((same.samples(), same.bit_rate), (2304, Some(128_000)));
        // A single frame is enough only where the file begins.
        assert_eq!(found(&[frames(1)]), Some((1, 0)));
        assert_eq!(found(&[vec![1], frames(1)]), None);
        assert_eq!(found(&[vec![1], frames(2)]), Some((2, 1)));
        assert_eq!(found(&[frames(1)[..416].to_vec()]), None);
        assert_eq!(found(&[vec![]]), None);
    }

    #[test]
    fn tags_are_no_audio() {
        let tags = [id3(100, 0), id3_with_footer(100), id3(0, 0), ape(true)];
        for (i, tag) in tags.iter().enumerate() {
            assert_eq!(found(&[tag.clone(), frames(3)]), Some((3, 0)), "{i}");
            assert_eq!(found(&[tag.clone(), id3(7, 0), frames(3)]), Some((3, 0)), "{i}");
            // A file to which another one was appended, and with remains of
            // something in front of the tag.
            assert_eq!(found(&[frames(3), tag.clone(), frames(4)]), Some((7, 0)), "{i}");
            assert_eq!(found(&[frames(3), vec![9; 5], tag.clone(), frames(4)]), Some((7, 5)), "{i}");
        }
        assert_eq!(behind_tags(&[id3(100, 0), ape(true), frames(1)].concat()[..]).unwrap(), 110 + 104);
        for (i, tag) in [id3v1(), ape(true), ape(false), id3_with_footer(100)].iter().enumerate() {
            assert_eq!(found(&[frames(3), tag.clone()]), Some((3, 0)), "{i}");
            assert_eq!(found(&[frames(3), tag.clone(), id3v1()]), Some((3, 0)), "{i}");
            // The last frame ends where the tag begins.
            assert_eq!(found(&[frames(3), frames(1)[..200].to_vec(), tag.clone()]), Some((3, 200)), "{i}");
        }
        // A tag that states more than there is.
        assert_eq!(found(&[frames(3), id3(100, 0)[..90].to_vec()]), Some((3, 90)));
        assert_eq!(found(&[id3(100, 0)]), None);
    }

    #[test]
    fn what_is_neither_a_frame_nor_a_tag_is_stated() {
        let junk = |n: usize| vec![0xAA; n];
        assert_eq!(found(&[junk(3000), frames(10)]), Some((10, 3000)));
        assert_eq!(found(&[frames(10), junk(150), frames(10)]), Some((20, 150)));
        assert_eq!(found(&[frames(10)[317..].to_vec()]), Some((9, 100)));
        // Zeros are padding, wherever they are.
        assert_eq!(found(&[vec![0; 500], frames(3), vec![0; 700], frames(3), vec![0; 900]]), Some((6, 0)));
        assert_eq!(found(&[frames(3), vec![0; 700], junk(1), frames(3)]), Some((6, 701)));
        // The frames of another stream do not belong to the first one.
        assert_eq!(found(&[frames(10), frame(OTHER).repeat(20)]), Some((10, 20 * 384)));
        assert_eq!(found(&[frames(10), frame(OTHER).repeat(3), frames(3)]), Some((13, 3 * 384)));
        // The audio has to begin early, and to be most of the file.
        assert_eq!(found(&[junk(65535), frames(200)]), Some((200, 65535)));
        assert_eq!(found(&[junk(65536), frames(200)]), None);
        assert_eq!(found(&[frames(10), junk(4170)]), Some((10, 4170)));
        assert_eq!(found(&[frames(10), junk(4171)]), None);
        assert_eq!(found(&[junk(1251), frames(3)]), Some((3, 1251)));
        assert_eq!(found(&[junk(1252), frames(3)]), None);
    }

    #[test]
    fn the_first_place_without_sound_is_stated() {
        let damage = |parts: &[Vec<u8>]| scan(&parts.concat()[..], |_, _, _| Ok(())).unwrap().unwrap().damage;
        let (three, tag, cut) = (frames(3), id3(7, 0), frames(1)[..300].to_vec());
        let end = 3 * 417;
        // Around the audio, bytes that belong to nothing take nothing away.
        for parts in [vec![vec![9; 50], three.clone(), vec![9; 50]], vec![tag.clone(), three.clone(), tag.clone(), vec![9; 50], id3v1()]] {
            assert_eq!(damage(&parts), None);
        }
        assert_eq!(damage(&[three.clone(), tag.clone(), three.clone()]), None);
        // Between two frames they do, also if they are zeros or lie at a tag.
        for bytes in [vec![9; 50], vec![0; 50]] {
            let expected = Some((Damage::Unknown, end, 3));
            assert_eq!(damage(&[three.clone(), bytes.clone(), three.clone()]), expected);
            assert_eq!(damage(&[three.clone(), bytes.clone(), tag.clone(), three.clone(), cut.clone()]), expected);
            let expected = Some((Damage::Unknown, end + 17, 3));
            assert_eq!(damage(&[three.clone(), tag.clone(), bytes.clone(), three.clone()]), expected);
        }
        assert_eq!(damage(&[three.clone(), cut.clone()]), Some((Damage::Cut, end, 3)));
        assert_eq!(damage(&[three.clone(), tag.clone(), cut.clone(), id3v1()]), Some((Damage::Cut, end + 17, 3)));
        assert_eq!(damage(&[three.clone(), vec![9; 50], cut.clone()]), None);
        let other = Damage::Other(Header::read(&OTHER).unwrap());
        assert_eq!(damage(&[three.clone(), frame(OTHER).repeat(3), three.clone()]), Some((other, end, 3)));
        assert_eq!(damage(&[three.clone(), vec![9; 50], frame(OTHER).repeat(3)]), Some((other, end + 50, 3)));
    }

    #[test]
    fn data_of_another_kind_is_no_audio() {
        let mut seed = 1u64;
        let random = std::iter::repeat_with(|| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 56) as u8
        });
        let random: Vec<u8> = random.take(1 << 20).collect();
        assert!(random.windows(4).filter(|d| Header::read(d).is_some()).count() > 100);
        for data in [random, vec![0; 100_000], vec![0xFF; 100_000]] {
            assert_eq!(found(&[data]), None);
        }
    }

    /// A tag frame with the fields of LAME.
    fn info(header: [u8; 4], at: usize, stated: u32, delay: u32, padding: u32) -> Vec<u8> {
        let fields = [&b"Info"[..], &[0, 0, 0, 15], &stated.to_be_bytes(), &[0; 108], b"LAME3.100", &[0; 12]].concat();
        let tag = [&fields[..], &(delay << 12 | padding).to_be_bytes()[1..]].concat();
        let mut frame = frame(header);
        frame[4..].fill(0);
        frame[at..at + tag.len()].copy_from_slice(&tag);
        frame
    }

    #[test]
    fn a_tag_frame_states_how_much_is_sound() {
        // Where the tag is: 10 seconds of LAME, with and without a CRC.
        for (header, at) in [
            ([0xFF, 0xFB, 0x90, 0x00], 36),
            ([0xFF, 0xFA, 0x90, 0x00], 36),
            ([0xFF, 0xFB, 0x90, 0xC0], 21),
            ([0xFF, 0xFA, 0x90, 0xC0], 21),
            ([0xFF, 0xF3, 0x80, 0x00], 21),
            ([0xFF, 0xF2, 0x80, 0x00], 21),
            ([0xFF, 0xF3, 0x80, 0xC0], 13),
            ([0xFF, 0xF2, 0x80, 0xC0], 13),
        ] {
            let file = [info(header, at, 384, 576, 792), frame(header).repeat(384)].concat();
            let stream = scan(&file[..], |_, _, _| Ok(())).unwrap().unwrap();
            let size = stream.header.samples() as u64;
            assert_eq!((stream.frames, stream.samples()), (384, 384 * size - 576 - 792), "{header:x?}");
            assert_eq!((stream.missing_frames(), stream.unrecognized), (Some(0), 0), "{header:x?}");
        }
        let samples = |count: usize, stated: u32, padding: u32| {
            let file = [info(FRAME, 36, stated, 576, padding), frames(count)].concat();
            let stream = scan(&file[..], |_, _, _| Ok(())).unwrap().unwrap();
            (stream.samples(), stream.missing_frames())
        };
        // The end is missing: the decoder returns all it can, 529 samples less
        // than the frames have.
        assert_eq!(samples(383, 384, 792), (383 * 1152 - 576 - 529, Some(1)));
        assert_eq!(samples(383, 384, 2000), (384 * 1152 - 576 - 2000, Some(1)));
        // More than stated: something was appended, and is not shortened.
        assert_eq!(samples(769, 384, 792), (884_520, Some(0)));
        assert_eq!(samples(5, 1, 4000), (4 * 1152, Some(0)));
        // The end of the sound cannot lie behind the output of the decoder.
        assert_eq!(samples(384, 384, 0), (384 * 1152 - 576 - 529, Some(0)));
        // The program was stopped before it could state the number.
        assert_eq!(samples(10, 0, 0), (11520 - 576 - 529, None));
        assert_eq!(samples(1, 1, 4000), (0, Some(0)));
    }

    #[test]
    fn delay_and_padding_belong_to_the_frames_that_the_tag_counts() {
        let parts = |count: usize, stated: u32, delay: u32, padding: u32| {
            let file = [info(FRAME, 36, stated, delay, padding), frames(count)].concat();
            scan(&file[..], |_, _, _| Ok(())).unwrap().unwrap().parts()
        };
        assert_eq!(parts(10, 10, 576, 792), [1105..11257, 11520..11520]);
        assert_eq!(parts(10, 0, 576, 792), [1105..11257, 11520..11520]);
        assert_eq!(parts(10, 4, 576, 792), [1105..4345, 4608..11520]);
        assert_eq!(parts(10, 11, 576, 792), [1105..11520, 11520..11520]);
        assert_eq!(parts(10, 11, 576, 2000), [1105..11201, 11520..11520]);
        // Without a decoder's delay behind it, the end is at the last frame.
        assert_eq!(parts(10, 4, 576, 100), [1105..4608, 4608..11520]);
        // More than one frame has, in front and behind.
        assert_eq!(parts(10, 1, 4000, 4000), [1152..1152, 1152..11520]);
        assert_eq!(parts(10, 4, 0, 4095), [529..1042, 4608..11520]);
    }

    #[test]
    fn a_tag_frame_is_not_audio_itself() {
        let mut vbri = frame(FRAME);
        vbri[36..40].copy_from_slice(b"VBRI");
        let stream = scan(&[vbri, frames(5)].concat()[..], |_, _, _| Ok(())).unwrap().unwrap();
        assert_eq!((stream.frames, stream.samples(), stream.missing_frames()), (5, 5760, None));
        // The delay is known only from encoders that state it there.
        let mut other = info(FRAME, 36, 5, 576, 792);
        other[156..160].copy_from_slice(b"XXXX");
        assert_eq!(scan(&[other, frames(5)].concat()[..], |_, _, _| Ok(())).unwrap().unwrap().samples(), 5760);
        assert_eq!(scan(&info(FRAME, 36, 5, 576, 792)[..], |_, _, _| Ok(())).unwrap_err().code, "no_audio_frames");
        // Only layer III has such frames.
        let mut layer2 = frame([0xFF, 0xFD, 0x80, 0]);
        layer2[36..40].copy_from_slice(b"Info");
        assert_eq!(found(&[layer2.repeat(3)]), Some((3, 0)));
    }

    #[test]
    fn the_time_grows_with_the_length_of_the_file() {
        // Rows of tags and of headers that lead nowhere.
        let started = std::time::Instant::now();
        let (audio, junk) = (frames(10_000), vec![0xAA]);
        for row in [id3(0, 0).repeat(400_000), [0xFF, 0xFB, 0x90, 0].repeat(1_000_000), b"TAG".repeat(1_000_000)] {
            assert!(found(&[audio.clone(), junk.clone(), row, junk.clone()]).is_some());
        }
        assert!(started.elapsed().as_secs() < 20);
    }
}
