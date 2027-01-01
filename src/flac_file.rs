//! Native FLAC files as movies (RFC 9639, §8 and §9.1). The rules are those of
//! the specification of FLAC, docs/flac-spec.md.

use crate::flac::{self, Header, StreamInfo};
use crate::input::{Input, Source};
use crate::movie::{Sample, Samples};
use crate::mpeg_audio::behind_tags;
use crate::mux::compose::full;
use crate::mux::foreign::{self, Facts, Foreign, ForeignTrack, Played};
use crate::mux::new_entries;
use crate::{corrupt, PErr, R};
use std::ops::Range;

/// So many bytes more are read whenever the ones at hand do not suffice.
const MORE: u64 = 1 << 20;
/// The longest frame: what the field for its length in STREAMINFO can hold.
const LONGEST: u64 = 1 << 24;
const HEADER: usize = flac::LONGEST_HEADER;

/// What a file states in front of its frames, and where they are.
pub struct Contents {
    pub info: StreamInfo,
    /// STREAMINFO as it is in the file.
    stated: Vec<u8>,
    title: Option<String>,
    /// Which loudspeakers the channels are for, if that is not the usual way.
    mask: Option<u32>,
    left_out: Vec<String>,
    /// From the first frame to the end of the last one.
    pub frames: Range<u64>,
}

/// Whether `source` is a FLAC file, possibly with the tags of an MP3 file in
/// front.
pub fn is_flac<S: Source + ?Sized>(source: &S) -> R<bool> {
    Ok(source.bytes(behind_tags(source)?, 4)? == b"fLaC")
}

fn invalid(message: String) -> PErr {
    corrupt("invalid_bitstream", &message)
}

/// The fields of a block VORBIS_COMMENT (§8.6). `None` if it is damaged.
fn comments(mut d: &[u8]) -> Option<Vec<(String, String)>> {
    let number = |d: &mut &[u8]| {
        let (number, rest) = d.split_first_chunk()?;
        *d = rest;
        Some(u32::from_le_bytes(*number) as usize)
    };
    let length = number(&mut d)?;
    d = d.get(length..)?;
    let count = number(&mut d)?;
    let mut fields = Vec::new();
    for _ in 0..count {
        let length = number(&mut d)?;
        let (field, rest) = d.split_at_checked(length)?;
        let (name, value) = std::str::from_utf8(field).ok()?.split_once('=')?;
        fields.push((name.to_ascii_uppercase(), value.to_string()));
        d = rest;
    }
    Some(fields)
}

/// The channel mask in the metadata blocks `d`, if they state one that fits
/// `channels` (§8.6.2).
pub fn stated_mask(d: &[u8], channels: usize) -> Option<u32> {
    let mut at = 0;
    while let Some(&[tag, a, b, c]) = d.get(at..at + 4) {
        let block = d.get(at + 4..at + 4 + u32::from_be_bytes([0, a, b, c]) as usize)?;
        if tag & 0x7F == 4 {
            return comments(block)?.iter().find(|field| field.0 == MASK).and_then(|field| mask(&field.1, channels));
        }
        at += 4 + block.len();
    }
    None
}

const MASK: &str = "WAVEFORMATEXTENSIBLE_CHANNEL_MASK";

fn mask(text: &str, channels: usize) -> Option<u32> {
    let digits = text.strip_prefix("0x").or(text.strip_prefix("0X"))?;
    let is_hexadecimal = digits.bytes().all(|digit| digit.is_ascii_hexdigit());
    let mask = u32::from_str_radix(digits, 16).ok().filter(|_| is_hexadecimal)?;
    (mask < 1 << 18 && mask.count_ones() as usize <= channels).then_some(mask)
}

/// Read the blocks in front of the frames (§8).
fn metadata<S: Source + ?Sized>(source: &S) -> R<Contents> {
    let start = behind_tags(source)?;
    let mut at = start + 4;
    let (mut found, mut title, mut mask_found) = (None, None, None);
    let mut left_out = Vec::new();
    if start > 0 {
        left_out.push("tags in front of the signature".to_string());
    }
    loop {
        let &[tag, a, b, c] = &source.bytes(at, 4)?[..] else {
            return Err(corrupt("truncated", "the file ends within its metadata blocks"));
        };
        let (kind, length) = (tag & 0x7F, u32::from_be_bytes([0, a, b, c]) as u64);
        let (body, end) = (at + 4, at + 4 + length);
        if end > source.length() {
            return Err(corrupt("truncated", &format!("the metadata block at byte {at} ends behind the end of the file")));
        }
        match (kind, &found) {
            (0, None) => {
                let stated = source.bytes(body, length.min(64) as usize)?;
                found = Some((StreamInfo::parse(&stated)?, stated));
            }
            (0, Some(_)) => return Err(invalid(format!("a second STREAMINFO at byte {at}"))),
            (_, None) => return Err(invalid("the first metadata block is not STREAMINFO".to_string())),
            (127, _) => return Err(invalid(format!("a metadata block of the forbidden type 127 at byte {at}"))),
            // Padding says nothing, and the seek table only where frames are.
            (1 | 3, _) => {}
            (4, Some((info, _))) => match comments(&source.bytes(body, length as usize)?) {
                Some(fields) => {
                    let mut others = fields.len();
                    for (name, value) in fields {
                        match &name[..] {
                            "TITLE" if title.is_none() => (title, others) = (Some(value), others - 1),
                            MASK if mask_found.is_none() => {
                                mask_found = mask(&value, info.channels);
                                others -= 1;
                                if mask_found.is_none() {
                                    left_out.push(MASK.to_string());
                                }
                            }
                            _ => {}
                        }
                    }
                    if others > 0 {
                        left_out.push(format!("VORBIS_COMMENT ({others} fields)"));
                    }
                }
                None => left_out.push("VORBIS_COMMENT (damaged)".to_string()),
            },
            (2, _) => left_out.push("APPLICATION".to_string()),
            (5, _) => left_out.push("CUESHEET".to_string()),
            (6, _) => left_out.push("PICTURE".to_string()),
            (other, _) => left_out.push(format!("a metadata block of the reserved type {other}")),
        }
        at = end;
        if tag & 0x80 != 0 {
            break;
        }
    }
    let (info, stated) = found.ok_or_else(|| invalid("there is no STREAMINFO".to_string()))?;
    Ok(Contents { info, stated, title, mask: mask_found, left_out, frames: at..at })
}

/// The bytes of a file from the start of a frame on.
struct Window<'a, S: ?Sized> {
    source: &'a S,
    /// Where the frame begins in the file, and in `bytes`.
    at: u64,
    first: usize,
    bytes: Vec<u8>,
}

impl<S: Source + ?Sized> Window<'_, S> {
    fn left(&self) -> u64 {
        self.source.length() - self.at
    }

    /// The bytes at hand.
    fn held(&self) -> &[u8] {
        &self.bytes[self.first..]
    }

    /// Have at least `count` bytes at hand, or all that are left.
    fn hold(&mut self, count: u64) -> R<()> {
        let held = self.held().len() as u64;
        if held < count.min(self.left()) {
            self.bytes.drain(..self.first);
            self.first = 0;
            self.bytes.extend(self.source.bytes(self.at + held, (count - held).max(MORE) as usize)?);
        }
        Ok(())
    }

    fn go_on(&mut self, count: usize) {
        self.at += count as u64;
        self.first += count;
    }

    /// The length of the frame, whose header is `header`. Another one with the
    /// number `next` follows, or none.
    fn frame_length(&mut self, info: &StreamInfo, header: &Header, next: u64) -> R<usize> {
        // The checksum of a frame with its own checksum is 0. Where that is so and
        // the header of the next frame begins, the frame ends. This is much faster
        // than decoding, and the decoder notices if a frame is not what it seems.
        let (mut sum, mut at) = (0, 0);
        loop {
            self.hold(at as u64 + MORE)?;
            let (d, is_all) = (self.held(), self.held().len() as u64 == self.left());
            let end = if is_all { d.len() } else { d.len() - HEADER };
            while at < end {
                // The first byte of a header, or what is left.
                let more = d[at..end].iter().position(|&byte| byte == 0xFF);
                let next_at = more.map_or(end, |more| at + more);
                sum = flac::crc16(sum, &d[at..next_at]);
                at = next_at;
                if at == end {
                    break;
                }
                if sum == 0 && at > 0 {
                    let follows = |other: &Header| other.variable == header.variable && other.number == next;
                    if Header::read(&d[at..d.len().min(at + HEADER)], info).is_ok_and(|other| follows(&other)) {
                        return Ok(at);
                    }
                }
                sum = flac::crc16(sum, &d[at..=at]);
                at += 1;
            }
            if is_all || at as u64 >= LONGEST {
                break;
            }
        }
        flac::frame_length(self.held(), info)
    }

    /// Whether the tags of an MP3 file begin here.
    fn has_tag(&self) -> bool {
        let d = self.held();
        d.starts_with(b"TAG") && self.left() == 128 || d.starts_with(b"APETAGEX") || d.starts_with(b"ID3")
    }
}

/// Find the frames of `source`, a file for which [`is_flac`] is true. `each` gets
/// the place of every frame and the number of its samples.
pub fn scan<S: Source + ?Sized>(source: &S, mut each: impl FnMut(Range<u64>, u32)) -> R<Contents> {
    let mut contents = metadata(source)?;
    let info = &contents.info;
    let start = contents.frames.start;
    let mut window = Window { source, at: start, first: 0, bytes: Vec::new() };
    let (mut number, mut samples, mut variable, mut is_short) = (0u64, 0u64, None, false);
    while window.left() > 0 {
        window.hold(HEADER as u64)?;
        let at = window.at;
        let is_whole = info.total_samples != 0 && samples == info.total_samples;
        let d = window.held();
        let header = match Header::read(&d[..d.len().min(HEADER)], info) {
            Ok(header) => header,
            // What lies behind the last frame is no part of the sound.
            Err(_) if is_whole || number > 0 && info.total_samples == 0 && window.has_tag() => break,
            Err(e) => return Err(PErr { message: format!("byte {at}: {}", e.message), ..e }),
        };
        if *variable.get_or_insert(header.variable) != header.variable {
            return Err(invalid(format!("byte {at}: the blocking strategy of the frames changes")));
        }
        // Before there was a bit for the strategy, different bounds said that the
        // frames state the numbers of samples (appendix B.1).
        let counts_samples = header.variable || info.min_block_size != info.max_block_size;
        let expected = if counts_samples { samples } else { number };
        if is_whole && header.number != expected {
            break;
        }
        if header.number != expected {
            return Err(invalid(format!("byte {at}: the frame has the number {}, not {expected}", header.number)));
        }
        if is_short {
            return Err(invalid(format!("byte {at}: a frame behind one that is shorter than STREAMINFO allows")));
        }
        if is_whole {
            let stated = info.total_samples;
            return Err(invalid(format!("byte {at}: a further frame behind the {stated} samples that STREAMINFO states")));
        }
        let next = if counts_samples { samples + header.count as u64 } else { number + 1 };
        let length = window.frame_length(info, &header, next).map_err(|e| PErr { message: format!("byte {at}: {}", e.message), ..e })?;
        window.go_on(length);
        each(at..window.at, header.count as u32);
        // Only the last one may be shorter.
        is_short = header.count < info.min_block_size;
        (number, samples) = (number + 1, samples + header.count as u64);
    }
    if number == 0 {
        return Err(corrupt("no_audio_frames", "there is no frame behind the metadata of the FLAC file"));
    }
    if info.total_samples != 0 && samples != info.total_samples {
        let message = format!("the file has {samples} samples, and STREAMINFO states {}", info.total_samples);
        return Err(corrupt(if samples < info.total_samples { "truncated" } else { "invalid_bitstream" }, &message));
    }
    contents.frames.end = window.at;
    Ok(contents)
}

/// A metadata block. `is_last` if it is the last one.
fn block(kind: u8, is_last: bool, content: &[u8]) -> Vec<u8> {
    let [_, length @ ..] = (content.len() as u32).to_be_bytes();
    [&[kind | (is_last as u8) << 7], &length[..], content].concat()
}

/// Read a FLAC file as a movie.
pub fn read(input: Input) -> R<(Input, Foreign)> {
    let (mut samples, mut time, mut begin) = (Samples::default(), 0i64, None);
    let contents = scan(&input, |place, count| {
        let offset = place.start - *begin.get_or_insert(place.start);
        let size = (place.end - place.start) as u32;
        let sample = Sample { offset, size, time, duration: count, shift: 0, sync: true, depends: 0, entry: 0 };
        samples.push(1, &sample);
        time += count as i64;
    })?;
    let Contents { info, stated, title, mask, left_out, frames } = contents;
    let blocks = match mask {
        None => block(0, true, &stated),
        // Whoever reads the movie needs it as well.
        Some(mask) => {
            let field = format!("{MASK}=0x{mask:X}");
            let comment = [&[0; 4][..], &1u32.to_le_bytes(), &(field.len() as u32).to_le_bytes(), field.as_bytes()].concat();
            [block(0, false, &stated), block(4, true, &comment)].concat()
        }
    };
    let config = full(b"dfLa", &blocks)?;
    let track = ForeignTrack {
        handler: *b"soun",
        entry: new_entries::sound(b"fLaC", &config, info.sample_rate, info.channels as u16, info.bits_per_sample as u16)?,
        timescale: info.sample_rate,
        played: vec![Played { start: 0, media: 0, length: samples.length() }],
        samples,
        size: (0.0, 0.0),
        matrix: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        language: *b"und",
        language_tag: None,
        name: String::new(),
        is_enabled: true,
        groups: Vec::new(),
    };
    let unrecognized = input.length() - frames.end;
    let (movie, _) = foreign::movie(input.part(frames), vec![track], Facts { title, ..Facts::default() })?;
    Ok((movie, Foreign { format: "flac", size: input.length(), unrecognized, left_out }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flac::tests::{stated, still};

    fn comments_of(fields: &[&str]) -> Vec<u8> {
        let texts = fields.iter().flat_map(|f| [&(f.len() as u32).to_le_bytes()[..], f.as_bytes()].concat());
        [&[0; 4][..], &(fields.len() as u32).to_le_bytes()].concat().into_iter().chain(texts).collect()
    }

    /// A file with these blocks behind STREAMINFO.
    fn file(total: u32, blocks: &[(u8, Vec<u8>)], frames: &[Vec<u8>]) -> Vec<u8> {
        let mut d = [&b"fLaC"[..], &block(0, blocks.is_empty(), &stated([16, 16], total, [0; 16]))].concat();
        for (i, (kind, content)) in blocks.iter().enumerate() {
            d.extend(block(*kind, i + 1 == blocks.len(), content));
        }
        d.extend(frames.concat());
        d
    }

    fn foreign(d: Vec<u8>) -> Foreign {
        read(Input::from(d)).unwrap().1
    }

    #[test]
    fn what_the_movie_lacks_is_named() {
        let frames = [still(0, 16, 5), still(1, 16, 6)];
        let left_out = |blocks: &[(u8, Vec<u8>)]| foreign(file(32, blocks, &frames)).left_out;
        let mask = |value: &str| format!("{MASK}={value}");
        assert!(left_out(&[(1, vec![0; 9]), (3, vec![0; 18]), (4, comments_of(&["title=a", &mask("0x4")]))]).is_empty());
        assert_eq!(left_out(&[(2, vec![0; 4]), (6, vec![0; 40]), (5, vec![0; 9]), (9, vec![])]), [
            "APPLICATION", "PICTURE", "CUESHEET", "a metadata block of the reserved type 9",
        ]);
        // The fields of each block count by themselves.
        assert_eq!(left_out(&[(4, comments_of(&["TITLE=a"])), (4, comments_of(&["ARTIST=x"]))]), ["VORBIS_COMMENT (1 fields)"]);
        assert_eq!(left_out(&[(4, comments_of(&["TITLE=a", "TITLE=b"]))]), ["VORBIS_COMMENT (1 fields)"]);
        // One channel cannot belong to two loudspeakers.
        assert_eq!(left_out(&[(4, comments_of(&[&mask("0x3")]))]), [MASK]);

        let behind = [&file(32, &[], &frames)[..], &file(32, &[], &frames)].concat();
        let length = behind.len() as u64 / 2;
        let found = foreign(behind);
        assert_eq!((found.unrecognized, found.lost()), (length, vec![format!("{length} bytes at the end of the file")]));
        assert!(foreign(file(32, &[], &frames)).lost().is_empty());
    }

    #[test]
    fn a_header_within_a_frame_does_not_end_it() {
        // A sample can look like the header of the next frame.
        let next = still(1, 16, 9);
        let mut inside = vec![2];
        inside.extend(&next[..8]);
        inside.resize(33, 0);
        let first = crate::flac::tests::finish(&[255, 248, 0x70, 0, 0, 0, 15], &inside);
        let d = file(32, &[], &[first.clone(), next.clone()]);
        let mut places = Vec::new();
        scan(&Input::from(d.clone()), |place, _| places.push(place.end - place.start)).unwrap();
        assert_eq!(places, [first.len() as u64, next.len() as u64]);

        // Wherever the file ends within its frames, it is truncated.
        for cut in d.len() - first.len() - next.len() + 1..d.len() {
            let error = scan(&Input::from(d[..cut].to_vec()), |_, _| ()).err().unwrap();
            assert_eq!(error.code, "truncated", "{cut}: {}", error.message);
        }
    }
}
