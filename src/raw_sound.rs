//! Files that are nothing but frames of sound, one behind the other, as movies:
//! AC-3 and E-AC-3 (ETSI TS 102 366), and AAC with ADTS headers (ISO/IEC
//! 14496-3). The rules are those of the decode specification, §4.4.

use crate::input::{Input, Source};
use crate::movie::{Sample, Samples};
use crate::mpeg_audio::{behind_tags, tags_end};
use crate::mux::foreign::{self, Facts, Foreign, ForeignTrack, Played};
use crate::transport::{adts_follows, read_frame, sound_entry, Heard, HEADER};
use crate::{corrupt, unsupported, R};

/// What [`read_frame`] calls them. The first one is also for E-AC-3.
const CODECS: [&str; 2] = ["ac3", "aac"];
/// So many frames in a row, or all that there are, show what a file is.
const ENOUGH: usize = 3;
/// The headers are read from blocks of this size.
const BLOCK: usize = 1 << 16;

struct Window<'a, S: ?Sized> {
    source: &'a S,
    at: u64,
    bytes: Vec<u8>,
}

impl<S: Source + ?Sized> Window<'_, S> {
    /// The bytes at `at`, as many as a header has, or fewer at the end of the file.
    fn header(&mut self, at: u64) -> R<&[u8]> {
        let is_held = at >= self.at && at + HEADER as u64 <= self.at + self.bytes.len() as u64;
        if !is_held {
            (self.at, self.bytes) = (at, self.source.bytes(at, BLOCK)?);
        }
        let from = (at - self.at) as usize;
        Ok(&self.bytes[from..self.bytes.len().min(from + HEADER)])
    }

    fn frame(&mut self, codec: &str, at: u64) -> R<Option<Heard>> {
        let d = self.header(at)?;
        if d.len() < HEADER {
            return Ok(None);
        }
        read_frame(codec, d)
    }
}

fn is_same(one: &Heard, other: &Heard) -> bool {
    let stream = |frame: &Heard| (frame.codec, frame.rate, frame.channels, frame.config);
    stream(one) == stream(other)
}

/// Where the frames of `source` begin, and the first one, if it is such a file.
fn start<S: Source + ?Sized>(source: &S) -> R<Option<(u64, &'static str, Heard)>> {
    let start = behind_tags(source)?;
    let mut window = Window { source, at: 0, bytes: Vec::new() };
    for codec in CODECS {
        let first = match window.frame(codec, start) {
            Ok(Some(first)) => first,
            // Any bytes can look like a frame that is not supported, two of them cannot.
            Err(e) if adts_follows(&source.bytes(start, BLOCK)?) == Some(true) => return Err(e),
            _ => continue,
        };
        let mut at = start + first.length as u64;
        let mut count = 1;
        while count < ENOUGH && at < source.length() {
            match window.frame(codec, at) {
                Ok(Some(next)) if next.depends || is_same(&first, &next) => at += next.length as u64,
                _ => break,
            }
            count += 1;
        }
        // A single frame that ends with the file, or behind it, is one as well.
        if !first.depends && (count == ENOUGH || at >= source.length()) {
            return Ok(Some((start, codec, first)));
        }
    }
    Ok(None)
}

pub fn is_raw_sound<S: Source + ?Sized>(source: &S) -> R<bool> {
    Ok(start(source)?.is_some())
}

/// Read a file for which [`is_raw_sound`] is true as a movie.
pub fn read(input: Input) -> R<(Input, Foreign)> {
    let Some((start, codec, first)) = start(&input)? else {
        return Err(unsupported("unsupported_format", "there are no frames of sound"));
    };
    let length = input.length();
    let mut left_out = Vec::new();
    if start > 0 {
        left_out.push("tags in front of the sound".to_string());
    }
    let mut window = Window { source: &input, at: 0, bytes: Vec::new() };
    let (mut samples, mut at) = (Samples::default(), start);
    // A frame can have others behind it that add to it. Together they are one sample.
    let mut held: Option<Sample> = None;
    let mut has_tags_between = false;
    while at < length {
        let Some(frame) = window.frame(codec, at)? else {
            let d = window.header(at)?;
            let is_tag = d.starts_with(b"TAG") || d.starts_with(b"APETAGEX") || d.starts_with(b"ID3");
            if is_tag {
                // Files of which each has a tag can have been put together to one.
                let end = tags_end(&input, at)?;
                if end == at || end == length {
                    break;
                }
                if window.frame(codec, end)?.is_some() {
                    has_tags_between = true;
                    at = end;
                    continue;
                }
                return Err(corrupt("invalid_bitstream", &format!("byte {end}: neither a frame of {} nor the end follows the tags", first.codec)));
            }
            if d.len() < HEADER {
                left_out.push(format!("an incomplete frame at the end ({} bytes)", length - at));
                break;
            }
            return Err(corrupt("invalid_bitstream", &format!("byte {at}: no frame of {} begins where the last one ends", first.codec)));
        };
        if at + frame.length as u64 > length {
            left_out.push(format!("an incomplete frame at the end ({} bytes)", length - at));
            break;
        }
        let size = (frame.length - frame.skipped) as u32;
        match &mut held {
            Some(sample) if frame.depends => {
                let too_long = || unsupported("unsupported_format", "a frame of sound is too long");
                sample.size = sample.size.checked_add(size).ok_or_else(too_long)?;
            }
            _ => {
                if !is_same(&first, &frame) {
                    let message = format!("byte {at}: the format of the sound changes within the file");
                    return Err(unsupported("unsupported_format", &message));
                }
                let offset = at + frame.skipped as u64 - start;
                let sample = Sample { offset, size, time: 0, duration: frame.samples, shift: 0, sync: true, depends: 0, entry: 0 };
                if let Some(last) = held.replace(sample) {
                    samples.push(1, &last);
                }
            }
        }
        at += frame.length as u64;
    }
    match held {
        Some(last) => samples.push(1, &last),
        None => return Err(corrupt("truncated", &format!("the file ends within its first frame of {}", first.codec))),
    }
    if has_tags_between {
        left_out.push("tags between the frames of the sound".to_string());
    }
    let count = samples.count() as u32;
    let track = ForeignTrack {
        handler: *b"soun",
        // The description of E-AC-3 needs the beginning of the frame behind the first one.
        entry: sound_entry(&first, &input.bytes(start, first.length + HEADER)?)?,
        timescale: first.rate,
        played: vec![Played { start: 0, media: 0, length: samples.length() }],
        samples,
        size: (0.0, 0.0),
        matrix: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        language: *b"und",
        language_tag: None,
        name: String::new(),
        is_enabled: true,
        groups: if first.codec == "aac" { foreign::roll(count, 1)? } else { Vec::new() },
    };
    let (movie, _) = foreign::movie(input.part(start..at), vec![track], Facts::default())?;
    let format = if first.codec == "aac" { "adts" } else { first.codec };
    Ok((movie, Foreign { format, size: length, unrecognized: length - at, left_out }))
}
