//! Reading PCM WAV (loudness specification §3.1, silence specification §2.1
//! and §3).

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

/// Reads a PCM WAV file: 8, 16, 24 or 32 bits, one or two channels. The
/// samples are interleaved and divided by 2^(bits - 1).
///
/// `component` names the caller in the message for more than two channels.
pub fn parse_wav(data: &[u8], component: &str) -> R<WavInfo> {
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

    let samples_per_channel_header = (data_size / block_align as usize) as u64;

    let codec_name = match bits_per_sample {
        8 => "pcm_u8",
        16 => "pcm_s16le",
        24 => "pcm_s24le",
        32 => "pcm_s32le",
        _ => "pcm",
    }
    .to_string();

    let bytes_per_sample = (bits_per_sample / 8) as usize;
    let total_samples = if bytes_per_sample > 0 {
        data_size / bytes_per_sample
    } else {
        0
    };
    let mut samples = Vec::with_capacity(total_samples);
    let raw = &data[data_off..data_off + data_size];

    match bits_per_sample {
        8 => {
            for &b in raw {
                let v = b as i32 - 128;
                samples.push(v as f64 / 128.0);
            }
        }
        16 => {
            for chunk in raw.chunks_exact(2) {
                let v = i16::from_le_bytes([chunk[0], chunk[1]]);
                samples.push(v as f64 / 32768.0);
            }
        }
        24 => {
            for chunk in raw.chunks_exact(3) {
                let mut v =
                    (chunk[0] as i32) | ((chunk[1] as i32) << 8) | ((chunk[2] as i32) << 16);
                if v & 0x0080_0000 != 0 {
                    v -= 1 << 24;
                }
                samples.push(v as f64 / 8388608.0);
            }
        }
        32 => {
            for chunk in raw.chunks_exact(4) {
                let v = i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                samples.push(v as f64 / 2147483648.0);
            }
        }
        _ => unreachable!(),
    }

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
