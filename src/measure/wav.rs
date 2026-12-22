//! Reading PCM WAV (loudness specification §3.1, silence specification §2.1
//! and §3), and comparing a WAV that has just been written with what it was
//! written from (decode specification §8.2, loudness specification §5.2).

use std::ops::Range;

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

fn detect_container(data: &[u8]) -> Option<&'static str> {
    if data.len() >= 8 && &data[4..8] == b"ftyp" {
        return Some("mp4/mov (ftyp)");
    }
    if data.len() >= 3 && &data[0..3] == b"ID3" {
        return Some("mp3 (ID3)");
    }
    if data.len() >= 2 && data[0] == 0xFF && (data[1] & 0xE0) == 0xE0 {
        return Some("mp3");
    }
    if data.len() >= 4 && &data[0..4] == b"OggS" {
        return Some("ogg");
    }
    if data.len() >= 4 && &data[0..4] == b"fLaC" {
        return Some("flac");
    }
    if data.len() >= 2 && data[0] == 0xFF && (data[1] & 0xF0) == 0xF0 {
        return Some("aac (adts)");
    }
    if data.len() >= 4 && &data[0..4] == b"FORM" {
        return Some("aiff");
    }
    if data.len() >= 4 && &data[0..4] == b"caff" {
        return Some("caf");
    }
    None
}

fn map_wav_codec(fmt: u16) -> &'static str {
    match fmt {
        0x0001 => "pcm",
        0x0003 => "ieee_float",
        0x0006 => "alaw",
        0x0007 => "mulaw",
        0x0002 => "ms_adpcm",
        0x0011 => "ima_adpcm",
        0x0055 => "mp3",
        0x2000 => "ac3",
        0xFFFE => "extensible",
        _ => "unknown",
    }
}

/// What the fmt chunk says, and where the samples are.
struct Header {
    audio_format: u16,
    bits_per_sample: u16,
    channels: u16,
    sample_rate: u32,
    block_align: u16,
    data: Range<usize>,
}

fn read_header(data: &[u8], component: &str) -> R<Header> {
    if data.len() < 12 || &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        if let Some(name) = detect_container(data) {
            return Err(unsupported(
                "decode_required",
                &format!(
                    "input appears to be {}, not PCM WAV; pass it through `decode` first",
                    name
                ),
            ));
        }
        return Err(unsupported("unsupported_format", "not a WAV file"));
    }

    let mut pos = 12usize;
    let mut fmt_chunk: Option<(u16, u16, u32, u16, u16)> = None;
    let mut data_chunk: Option<(usize, usize)> = None;

    while pos + 8 <= data.len() {
        let cid = &data[pos..pos + 4];
        let csize = u32::from_le_bytes([
            data[pos + 4],
            data[pos + 5],
            data[pos + 6],
            data[pos + 7],
        ]) as usize;
        let body_start = pos + 8;
        if body_start + csize > data.len() {
            return Err(corrupt("truncated", "chunk runs past end of file"));
        }
        if cid == b"fmt " {
            if csize < 16 {
                return Err(corrupt("truncated", "fmt chunk too small"));
            }
            let af = u16::from_le_bytes([data[body_start], data[body_start + 1]]);
            let ch = u16::from_le_bytes([data[body_start + 2], data[body_start + 3]]);
            let sr = u32::from_le_bytes([
                data[body_start + 4],
                data[body_start + 5],
                data[body_start + 6],
                data[body_start + 7],
            ]);
            let ba = u16::from_le_bytes([data[body_start + 12], data[body_start + 13]]);
            let bits = u16::from_le_bytes([data[body_start + 14], data[body_start + 15]]);
            let mut resolved_fmt = af;
            if af == 0xFFFE && csize >= 40 {
                let sub_fmt =
                    u16::from_le_bytes([data[body_start + 24], data[body_start + 25]]);
                let guid_tail: [u8; 14] = [
                    0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B,
                    0x71,
                ];
                if &data[body_start + 26..body_start + 40] == &guid_tail[..] {
                    resolved_fmt = sub_fmt;
                }
            }
            fmt_chunk = Some((resolved_fmt, ch, sr, ba, bits));
        } else if cid == b"data" {
            data_chunk = Some((body_start, csize));
        }
        let mut adv = csize;
        if adv % 2 == 1 {
            adv += 1;
        }
        pos = body_start + adv;
    }

    let (audio_format, channels, sample_rate, block_align, bits_per_sample) =
        fmt_chunk.ok_or_else(|| corrupt("invalid_header", "missing fmt chunk"))?;
    let (data_off, data_size) =
        data_chunk.ok_or_else(|| corrupt("invalid_header", "missing data chunk"))?;

    if channels == 0 {
        return Err(corrupt("invalid_header", "channels is zero"));
    }
    if sample_rate == 0 {
        return Err(corrupt("invalid_header", "sample rate is zero"));
    }

    if audio_format == 1 {
        if ![8u16, 16, 24, 32].contains(&bits_per_sample) {
            return Err(corrupt(
                "invalid_header",
                "invalid bits_per_sample for PCM",
            ));
        }
    }

    let expected_ba = channels * (bits_per_sample / 8);
    if block_align != expected_ba {
        return Err(corrupt(
            "invalid_header",
            "block_align does not match channels and bits_per_sample",
        ));
    }

    if channels > 2 {
        return Err(unsupported(
            "unsupported_format",
            &format!("channels > 2 are not supported in {}", component),
        ));
    }

    if audio_format != 1 {
        let name = map_wav_codec(audio_format);
        return Err(unsupported(
            "unsupported_format",
            &format!(
                "unsupported wav codec: {} (format tag 0x{:04x})",
                name, audio_format
            ),
        ));
    }

    if block_align == 0 || data_size % (block_align as usize) != 0 {
        return Err(corrupt(
            "invalid_header",
            "data size is not a multiple of block_align",
        ));
    }

    Ok(Header {
        audio_format,
        bits_per_sample,
        channels,
        sample_rate,
        block_align,
        data: data_off..data_off + data_size,
    })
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
    let Header {
        audio_format,
        bits_per_sample,
        channels,
        sample_rate,
        block_align,
        data: place,
    } = read_header(data, component)?;

    let samples_per_channel_header = (place.len() / block_align as usize) as u64;

    let codec_name = match bits_per_sample {
        8 => "pcm_u8",
        16 => "pcm_s16le",
        24 => "pcm_s24le",
        32 => "pcm_s32le",
        _ => "pcm",
    }
    .to_string();

    // A power of two, so the product is exact.
    let step = 1.0 / (1u64 << (bits_per_sample - 1)) as f64;
    let samples: Vec<f64> = data[place]
        .chunks_exact(bits_per_sample as usize / 8)
        .map(|b| stored(b) as f64 * step)
        .collect();

    let samples_per_channel_decoded = (samples.len() / channels as usize) as u64;

    Ok(WavInfo {
        audio_format,
        bits_per_sample,
        channels,
        sample_rate,
        block_align,
        codec_name,
        samples,
        samples_per_channel_decoded,
        samples_per_channel_header,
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
    let file_frames = h.data.len() / h.block_align as usize;
    let mut corresponding = 0u64;
    for (f, frame) in (0..frames).zip(file[h.data].chunks_exact(h.block_align as usize)) {
        for (c, bytes) in (0..channels).zip(frame.chunks_exact(h.bits_per_sample as usize / 8)) {
            corresponding += ((stored(bytes) as f64 - value(f, c)).abs() <= ROUNDING) as u64;
        }
    }
    let positions = frames.max(file_frames) as u64 * channels.max(h.channels as usize) as u64;
    Ok(positions - corresponding)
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
}
