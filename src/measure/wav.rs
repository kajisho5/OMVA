//! Reading PCM WAV part by part (loudness specification §3.1, silence
//! specification §2.1 and §3), and comparing what has just been written with
//! what it was written from (decode specification §8.2, loudness specification
//! §5.2).

use std::ops::Range;

use crate::input::Source;
use crate::probe::{self, Kind};
use crate::wav::{self, Wav};
use crate::{corrupt, unsupported, R};

/// What the file states, if it is PCM of 8, 16, 24 or 32 bits with one or two
/// channels.
fn read_header<S: Source + ?Sized>(data: &S, component: &str) -> R<Wav> {
    let other = match probe::kind(data)? {
        Kind::Wav => None,
        Kind::Movie => Some("MP4/MOV"),
        Kind::MpegAudio(audio) if audio.header.layer == 3 => Some("MP3"),
        Kind::MpegAudio(_) => {
            let message = "the input is MPEG audio of Layer I or II, not PCM WAV; `decode` does not read it either";
            return Err(unsupported("unsupported_format", message));
        }
    };
    if let Some(name) = other {
        let message = format!("the input is {name}, not PCM WAV; pass it through `decode` first");
        return Err(unsupported("decode_required", &message));
    }
    let wav = wav::read(data)?;
    if wav.channels > 2 {
        let message = format!("channels > 2 are not supported in {component}");
        return Err(unsupported("unsupported_format", &message));
    }
    if wav.format != 1 {
        let message = format!("unsupported wav codec: {} (format tag 0x{:04x})", wav.codec(), wav.format);
        return Err(unsupported("unsupported_format", &message));
    }
    if ![8, 16, 24, 32].contains(&wav.bits_per_sample) {
        return Err(corrupt("invalid_header", "invalid bits_per_sample for PCM"));
    }
    if (wav.data.end - wav.data.start) % wav.block_align as u64 != 0 {
        return Err(corrupt("invalid_header", "data size is not a multiple of block_align"));
    }
    Ok(wav)
}

/// One stored sample as an integer. 8-bit samples are stored with an offset
/// of 128, which is taken off.
fn stored(bytes: &[u8]) -> i32 {
    match *bytes {
        [a] => a as i32 - 128,
        [a, b] => i16::from_le_bytes([a, b]) as i32,
        [a, b, c] => i32::from_le_bytes([0, a, b, c]) >> 8,
        [a, b, c, d] => i32::from_le_bytes([a, b, c, d]),
        _ => unreachable!("read_header accepts 8, 16, 24 and 32 bits only"),
    }
}

/// The integers of samples that are stored in `width` bytes each.
fn integers(bytes: &[u8], width: usize) -> Vec<i32> {
    // A loop of its own for each width, so that a processor can take several
    // samples at once.
    match width {
        1 => bytes.iter().map(|&a| (a as i32).wrapping_sub(128)).collect(),
        2 => bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as i32).collect(),
        3 => bytes.chunks_exact(3).map(|b| i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8).collect(),
        _ => bytes.chunks_exact(4).map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect(),
    }
}

/// A PCM WAV file of 8, 16, 24 or 32 bits with one or two channels, whose
/// samples are read part by part.
pub struct Pcm<S> {
    source: S,
    pub wav: Wav,
}

/// So many bytes are read at once. It is a multiple of the size of every frame.
const PART: u64 = 24 << 12;

impl<S: Source> Pcm<S> {
    /// `component` names the caller in the message for more than two channels.
    pub fn open(source: S, component: &str) -> R<Pcm<S>> {
        let wav = read_header(&source, component)?;
        Ok(Pcm { source, wav })
    }

    /// Open a file that has just been written. One that states less or more
    /// than it has is an error, even where other readers get by with it.
    ///
    /// This must not share code with a writer: it is what an exit verification
    /// uses to look at the content of the file and not only at its header.
    pub fn written(source: S, component: &str) -> R<Pcm<S>> {
        let pcm = Pcm::open(source, component)?;
        let Range { start, end } = pcm.wav.data;
        let stated = |at: u64, width: usize| -> R<u64> {
            Ok(pcm.source.bytes(at, width)?.iter().rev().fold(0, |value, &byte| value << 8 | byte as u64))
        };
        // The size of the file without its first 8 bytes, and that of the
        // samples. A long file states both in its first chunk.
        let sizes = match &pcm.source.bytes(0, 4)?[..] {
            b"RF64" => (stated(20, 8)?, stated(28, 8)?),
            _ => (stated(4, 4)?, stated(start - 4, 4)?),
        };
        let has_padding = pcm.size() % 2 == 0;
        if pcm.wav.rest > 0 || !has_padding || sizes != (pcm.size() - 8, end - start) {
            return Err(corrupt("invalid_header", "the file does not state correctly where its samples end"));
        }
        Ok(pcm)
    }

    /// The size of the file.
    pub fn size(&self) -> u64 {
        self.source.length()
    }

    /// How many frames the file states.
    pub fn frames(&self) -> u64 {
        (self.wav.data.end - self.wav.data.start) / self.wav.block_align as u64
    }

    /// All samples, part by part: interleaved, and as the integers that are
    /// stored, those of 8 bits without their offset.
    pub fn parts(&self) -> impl Iterator<Item = R<Vec<i32>>> + '_ {
        let Range { start, end } = self.wav.data;
        (start..end).step_by(PART as usize).map(move |at| {
            let bytes = self.source.bytes(at, PART.min(end - at) as usize)?;
            Ok(integers(&bytes, self.wav.sample_width() as usize))
        })
    }
}

/// How far a stored sample may be from the value it was written from, in
/// steps of the stored integer: half a step for rounding to the nearest
/// integer, and a margin for a product formed in single precision (its error
/// is at most 2^-10 step in 16 bits).
const ROUNDING: f64 = 0.501;

/// Whether the integer `stored` can have been written from `value`, which is in
/// steps of the integer.
pub fn is_rounded(value: f64, stored: i32) -> bool {
    (stored as f64 - value).abs() <= ROUNDING
}

/// Counts the samples in `data`, the content of a `data` chunk, that correspond
/// to `value(frame, channel)`. A sample has `width` bytes.
pub fn corresponding(data: &[u8], width: usize, channels: usize, value: impl Fn(usize, usize) -> f64) -> u64 {
    let corresponds = |(i, bytes): (usize, &[u8])| is_rounded(value(i / channels, i % channels), stored(bytes));
    data.chunks_exact(width).enumerate().filter(|sample| corresponds(*sample)).count() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTHS: [u16; 4] = [8, 16, 24, 32];

    /// A WAV file made by hand from the integers to store.
    fn wav(bits: u16, channels: u16, stored: &[i32]) -> Vec<u8> {
        let mut body = Vec::new();
        for &s in stored {
            match bits {
                8 => body.push((s + 128) as u8),
                _ => body.extend_from_slice(&s.to_le_bytes()[..bits as usize / 8]),
            }
        }
        let block = channels * (bits / 8);
        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&(36 + body.len() as u32).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&48000u32.to_le_bytes());
        out.extend_from_slice(&(48000 * block as u32).to_le_bytes());
        out.extend_from_slice(&block.to_le_bytes());
        out.extend_from_slice(&bits.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    fn open(file: &[u8]) -> R<Pcm<&[u8]>> {
        Pcm::open(file, "test")
    }

    fn samples(pcm: &Pcm<&[u8]>) -> Vec<i32> {
        pcm.parts().flat_map(|part| part.unwrap()).collect()
    }

    fn code(result: R<Pcm<&[u8]>>) -> String {
        result.err().map(|e| e.code).unwrap_or_default()
    }

    #[test]
    fn only_formats_that_decode_reads_are_sent_to_it() {
        // Three frames of 384 bytes each: 128 kbit/s at 48 kHz.
        let frames = |a: u8, b: u8| [&[0xFF, a, b, 0][..], &[0; 380]].concat().repeat(3);
        assert_eq!(code(open(&frames(0xFB, 0x94))), "decode_required", "Layer III");
        assert_eq!(code(open(b"\0\0\0\x08moov")), "decode_required");
        assert_eq!(code(open(&frames(0xFD, 0x84))), "unsupported_format", "Layer II");
        assert_eq!(code(open(b"fLaC\0\0\0\x22")), "unsupported_format");
    }

    /// Longer than the parts in which it is read, and with every rest.
    #[test]
    fn every_width_reads_back_the_integers_that_were_stored() {
        for bits in WIDTHS {
            let top = (1i64 << (bits - 1)) as f64;
            let ends = [-top, -top + 1.0, -2.0, -1.0, 0.0, 1.0, 2.0, top - 1.0].map(|x| x as i32);
            for channels in [1, 2] {
                let count = PART as usize / (bits / 8) as usize;
                for length in [0, 8, count - 2, count, count + 2, 2 * count + 6] {
                    let stored: Vec<i32> = ends.iter().copied().cycle().take(length).collect();
                    let file = wav(bits, channels, &stored);
                    let pcm = open(&file).unwrap();
                    assert!(samples(&pcm) == stored, "{length} samples of {bits} bits");
                    assert_eq!(pcm.frames(), (length / channels as usize) as u64);
                }
            }
        }
    }

    #[test]
    fn a_sample_may_be_half_a_step_away_and_no_more() {
        for bits in WIDTHS {
            let file = wav(bits, 1, &[-3, 0, 3]);
            for (off, right) in [(0.0, 3), (0.5, 3), (-0.5, 3), (0.502, 0), (-0.502, 0), (1.0, 0), (f64::NAN, 0)] {
                let source = [-3.0 + off, off, 3.0 + off];
                let found = corresponding(&file[44..], bits as usize / 8, 1, |frame, _| source[frame]);
                assert_eq!(found, right, "{bits} bits, {off} step away");
            }
        }
    }

    #[test]
    fn a_file_that_was_just_written_has_to_state_where_its_samples_end() {
        let file = wav(16, 1, &[1, 2, 3, 4]);
        // The bytes of `file` with `value` in the four bytes at `at`.
        let with = |at: usize, value: u32| {
            let mut file = file.clone();
            file[at..at + 4].copy_from_slice(&value.to_le_bytes());
            file
        };
        assert_eq!(samples(&Pcm::written(&file[..], "test").unwrap()), [1, 2, 3, 4]);
        // An unknown size, bytes behind the samples, and samples behind the
        // data chunk: what is measured is clear, but no writer may do it.
        for (what, file, count) in [
            ("unknown size", with(40, u32::MAX), 4),
            ("another size of the file", with(4, 45), 4),
            ("trailing bytes", [&file[..], b"abc"].concat(), 4),
            ("samples behind the chunk", with(40, 6), 3),
            ("no padding", wav(8, 1, &[1, 2, 3]), 3),
        ] {
            assert_eq!(open(&file).unwrap().frames(), count, "{what}");
            assert_eq!(code(Pcm::written(&file[..], "test")), "invalid_header", "{what}");
        }
        for cut in [0, 11, 43, file.len() - 1] {
            assert!(Pcm::written(&file[..cut], "test").is_err(), "{cut} bytes");
        }
    }

    #[test]
    fn what_is_not_measured_is_refused_with_its_reason() {
        let file = wav(16, 2, &[1, 2, 3, 4]);
        let changed = |at: usize, bytes: &[u8]| {
            let mut file = file.clone();
            file[at..at + bytes.len()].copy_from_slice(bytes);
            code(open(&file))
        };
        // Another container, other sound data, and other formats.
        assert_eq!(code(open(&crate::test_files::ftyp())), "decode_required");
        assert_eq!(code(open(&[&[0xFF, 0xFB, 0x90, 0][..], &[0; 413]].concat().repeat(3))), "decode_required");
        assert_eq!(code(open(b"fLaC and more")), "unsupported_format");
        assert_eq!(code(open(b"no media at all")), "unsupported_format");
        // Three channels, float, 12 bits in 16, half a frame at the end.
        assert_eq!(code(open(&wav(16, 3, &[1, 2, 3]))), "unsupported_format");
        assert_eq!(changed(20, &[3]), "unsupported_format");
        assert_eq!(changed(34, &[12]), "invalid_header");
        assert_eq!(changed(40, &[6]), "invalid_header");
        assert_eq!(changed(36, b"junk"), "missing_required_box");
        assert_eq!(code(open(&file[..file.len() - 1])), "truncated");
    }
}
