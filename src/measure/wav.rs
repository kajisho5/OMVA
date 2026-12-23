//! Reading PCM WAV (loudness specification §3.1, silence specification §2.1
//! and §3), and comparing a WAV that has just been written with what it was
//! written from (decode specification §8.2, loudness specification §5.2).

use std::ops::Range;

use crate::probe::{self, Kind};
use crate::wav::{self, Wav};
use crate::{corrupt, unsupported, R};

pub struct WavInfo {
    pub audio_format: u16,
    pub bits_per_sample: u16,
    pub channels: u16,
    pub sample_rate: u32,
    pub block_align: u16,
    pub codec_name: String,
    pub samples: Vec<f64>,
    pub samples_per_channel_decoded: u64,
    pub samples_per_channel_header: u64,
}

/// What the file states, if it is PCM of 8, 16, 24 or 32 bits with one or two
/// channels.
fn read_header(data: &[u8], component: &str) -> R<Wav> {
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

/// Where the samples are in the bytes of the file.
fn place(wav: &Wav) -> Range<usize> {
    wav.data.start as usize..wav.data.end as usize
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

/// Reads a PCM WAV file: 8, 16, 24 or 32 bits, one or two channels. The
/// samples are interleaved and divided by 2^(bits - 1).
///
/// `component` names the caller in the message for more than two channels.
pub fn parse_wav(data: &[u8], component: &str) -> R<WavInfo> {
    let wav = read_header(data, component)?;
    let (bits_per_sample, channels) = (wav.bits_per_sample, wav.channels);

    // A power of two, so the product is exact.
    let step = 1.0 / (1u64 << (bits_per_sample - 1)) as f64;
    let samples: Vec<f64> = data[place(&wav)]
        .chunks_exact(bits_per_sample as usize / 8)
        .map(|b| stored(b) as f64 * step)
        .collect();

    let samples_per_channel_decoded = (samples.len() / channels as usize) as u64;

    Ok(WavInfo {
        audio_format: wav.format,
        bits_per_sample,
        channels,
        sample_rate: wav.sample_rate,
        block_align: wav.block_align,
        codec_name: wav.codec(),
        samples,
        samples_per_channel_decoded,
        samples_per_channel_header: (wav.data.end - wav.data.start) / wav.block_align as u64,
    })
}

/// How far a stored sample may be from the value it was written from, in
/// steps of the stored integer: half a step for rounding to the nearest
/// integer, and a margin for a product formed in single precision (its error
/// is at most 2^-10 step in 16 bits).
const ROUNDING: f64 = 0.501;

/// Reads `file` back as PCM WAV and counts the samples that do not hold what
/// they were written from.
///
/// `value(frame, channel)` is what the writer was given for that sample, in
/// steps of the stored integer (8-bit samples counted from their middle value
/// 128) and limited to the range of the format. NaN corresponds to nothing.
/// `frames` and `channels` say how many samples there should be; a sample that
/// exists on one side only is counted too.
///
/// A file that states less or more than it has is an error, even where other
/// readers get by with it.
///
/// This must not share code with a writer: it is what an exit verification
/// uses to look at the content of the file and not only at its header.
pub fn mismatched_samples(
    file: &[u8],
    component: &str,
    frames: usize,
    channels: usize,
    value: impl Fn(usize, usize) -> f64,
) -> R<u64> {
    let h = read_header(file, component)?;
    let place = place(&h);
    let stated = file[..place.start].last_chunk().map(|&size| u32::from_le_bytes(size));
    if h.rest > 0 || stated.map(u64::from) != Some(place.len() as u64) {
        return Err(corrupt("invalid_header", "the file does not state correctly where its samples end"));
    }
    let file_frames = place.len() / h.block_align as usize;
    let expected = |frame, channel| if frame < frames && channel < channels { value(frame, channel) } else { f64::NAN };
    let found = corresponding(&file[place], h.bits_per_sample as usize / 8, h.channels as usize, expected);
    let positions = frames.max(file_frames) as u64 * channels.max(h.channels as usize) as u64;
    Ok(positions - found)
}

/// Counts the samples in `data`, the content of a `data` chunk, that correspond
/// to `value(frame, channel)`. A sample has `width` bytes.
pub fn corresponding(data: &[u8], width: usize, channels: usize, value: impl Fn(usize, usize) -> f64) -> u64 {
    let corresponds = |(i, bytes): (usize, &[u8])| (stored(bytes) as f64 - value(i / channels, i % channels)).abs() <= ROUNDING;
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

    fn count(file: &[u8], channels: usize, source: &[f64]) -> u64 {
        mismatched_samples(file, "test", source.len() / channels, channels, |f, c| {
            source[f * channels + c]
        })
        .unwrap()
    }

    #[test]
    fn only_formats_that_decode_reads_are_sent_to_it() {
        // Three frames of 384 bytes each: 128 kbit/s at 48 kHz.
        let frames = |a: u8, b: u8| [&[0xFF, a, b, 0][..], &[0; 380]].concat().repeat(3);
        let code = |data: &[u8]| parse_wav(data, "test").err().map(|e| e.code).unwrap_or_default();
        assert_eq!(code(&frames(0xFB, 0x94)), "decode_required", "Layer III");
        assert_eq!(code(b"\0\0\0\x08moov"), "decode_required");
        assert_eq!(code(&frames(0xFD, 0x84)), "unsupported_format", "Layer II");
        assert_eq!(code(b"fLaC\0\0\0\x22"), "unsupported_format");
    }

    #[test]
    fn every_width_reads_back_the_integers_that_were_stored() {
        for bits in WIDTHS {
            let top = (1i64 << (bits - 1)) as f64;
            let stored = [-top, -top + 1.0, -2.0, -1.0, 0.0, 1.0, 2.0, top - 1.0];
            let ints: Vec<i32> = stored.iter().map(|&s| s as i32).collect();
            let info = parse_wav(&wav(bits, 2, &ints), "test").unwrap();
            let back: Vec<f64> = info.samples.iter().map(|&x| x * top).collect();
            assert_eq!(back, stored, "{bits} bits");
            assert_eq!(count(&wav(bits, 2, &ints), 2, &stored), 0, "{bits} bits");
        }
    }

    #[test]
    fn a_sample_may_be_half_a_step_away_and_no_more() {
        for bits in WIDTHS {
            let file = wav(bits, 1, &[-3, 0, 3]);
            for (off, bad) in [(0.0, 0), (0.5, 0), (-0.5, 0), (0.502, 3), (-0.502, 3), (1.0, 3)] {
                let source = [-3.0 + off, off, 3.0 + off];
                assert_eq!(count(&file, 1, &source), bad, "{bits} bits, {off} step away");
            }
        }
    }

    #[test]
    fn planted_defects_are_counted_sample_by_sample() {
        // 50 frames in which no two samples are equal, so that every sample
        // that moves is one that no longer corresponds.
        let left: Vec<i32> = (0..50).map(|i| 200 * i - 5000).collect();
        let right: Vec<i32> = (0..50).map(|i| 200 * i + 5100).collect();
        let weave = |a: &[i32], b: &[i32]| -> Vec<i32> {
            a.iter().zip(b).flat_map(|(&l, &r)| [l, r]).collect()
        };
        let good = weave(&left, &right);
        let source: Vec<f64> = good.iter().map(|&s| s as f64).collect();
        assert_eq!(count(&wav(16, 2, &good), 2, &source), 0);

        assert_eq!(count(&wav(16, 2, &weave(&right, &left)), 2, &source), 100, "channels swapped");
        let mut late = vec![0, 0];
        late.extend_from_slice(&good[..98]);
        assert_eq!(count(&wav(16, 2, &late), 2, &source), 100, "one frame late");
        for step in [-1, 1] {
            let mut one = good.clone();
            one[61] += step;
            assert_eq!(count(&wav(16, 2, &one), 2, &source), 1, "one sample {step} step off");
        }
        assert_eq!(count(&wav(16, 2, &good[..98]), 2, &source), 2, "last frame missing");
        assert_eq!(count(&wav(16, 2, &[&good[..], &[7, 7]].concat()), 2, &source), 2, "one frame more");
        assert_eq!(count(&wav(16, 2, &[]), 2, &source), 100, "no samples at all");
        // Same samples, but the header says one channel: 100 frames of one
        // channel against 50 of two. Only the first sample is where it was.
        assert_eq!(count(&wav(16, 1, &good), 2, &source), 199, "stereo written as mono");

        let mut broken = source.clone();
        broken[10] = f64::NAN;
        broken[11] = f64::INFINITY;
        assert_eq!(count(&wav(16, 2, &good), 2, &broken), 2, "values that are not finite");
    }

    #[test]
    fn a_file_that_is_not_pcm_wav_is_an_error_and_not_a_count() {
        let file = wav(16, 1, &[1, 2, 3]);
        for cut in [0, 11, 43, file.len() - 1] {
            assert!(mismatched_samples(&file[..cut], "test", 0, 1, |_, _| 0.0).is_err(), "{cut} bytes");
        }
    }

    /// The bytes of `file` with `value` in the four bytes at `at`.
    fn with(file: &[u8], at: usize, value: u32) -> Vec<u8> {
        let mut file = file.to_vec();
        file[at..at + 4].copy_from_slice(&value.to_le_bytes());
        file
    }

    #[test]
    fn a_file_that_was_just_written_has_to_state_where_its_samples_end() {
        let file = wav(16, 1, &[1, 2, 3, 4]);
        // An unknown size, bytes behind the samples, and samples behind the
        // data chunk: what is measured is clear, but no writer may do it.
        for (what, file, samples) in [
            ("unknown size", with(&file, 40, u32::MAX), 4),
            ("trailing bytes", [&file[..], b"abc"].concat(), 4),
            ("samples behind the chunk", with(&file, 40, 6), 3),
        ] {
            let info = parse_wav(&file, "test").unwrap();
            assert_eq!(info.samples_per_channel_decoded, samples, "{what}");
            let error = mismatched_samples(&file, "test", 4, 1, |f, _| f as f64 + 1.0).unwrap_err();
            assert_eq!((error.category.as_str(), error.code.as_str()), ("corrupt_file", "invalid_header"), "{what}");
        }
    }

    #[test]
    fn what_is_not_measured_is_refused_with_its_reason() {
        let file = wav(16, 2, &[1, 2, 3, 4]);
        let code = |file: &[u8]| parse_wav(file, "test").err().map(|e| e.code).unwrap();
        let changed = |at: usize, bytes: &[u8]| {
            let mut file = file.clone();
            file[at..at + bytes.len()].copy_from_slice(bytes);
            code(&file)
        };
        // Another container, other sound data, and other formats.
        assert_eq!(code(&crate::test_files::ftyp()), "decode_required");
        assert_eq!(code(&[&[0xFF, 0xFB, 0x90, 0][..], &[0; 413]].concat().repeat(3)), "decode_required");
        assert_eq!(code(b"fLaC and more"), "unsupported_format");
        assert_eq!(code(b"no media at all"), "unsupported_format");
        // Three channels, float, 12 bits in 16, half a frame at the end.
        assert_eq!(code(&wav(16, 3, &[1, 2, 3])), "unsupported_format");
        assert_eq!(changed(20, &[3]), "unsupported_format");
        assert_eq!(changed(34, &[12]), "invalid_header");
        assert_eq!(changed(40, &[6]), "invalid_header");
        assert_eq!(changed(36, b"junk"), "missing_required_box");
        assert_eq!(code(&file[..file.len() - 1]), "truncated");
    }
}
