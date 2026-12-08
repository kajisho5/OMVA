#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};

#[path = "usage.rs"]
mod usage;

#[path = "mp3_tables.rs"]
mod mp3_tables;

#[path = "mp3.rs"]
mod mp3;

// DecodedTrack at crate root: mp3.rs imports it from crate:: (same
// definition as the decode part's).
pub struct DecodedTrack {
    pub sample_rate: u32,
    pub channels: usize,
    pub pcm: Vec<Vec<f32>>,
    pub frames_decoded: usize,
    pub priming_skipped: usize,
}

// ===================== Error handling / escaping (family-common) =====================
// ---------------- error type ----------------

pub struct PErr {
    pub code: String,
    pub category: String,
    pub message: String,
}

impl PErr {
    fn new(category: &str, code: &str, message: impl Into<String>) -> Self {
        PErr {
            code: code.to_string(),
            category: category.to_string(),
            message: message.into(),
        }
    }
}

pub type R<T> = Result<T, PErr>;

pub fn corrupt(code: &str, msg: &str) -> PErr {
    PErr::new("corrupt_file", code, msg)
}
pub fn unsupported(code: &str, msg: &str) -> PErr {
    PErr::new("unsupported_format", code, msg)
}
pub fn io_err(code: &str, msg: &str) -> PErr {
    PErr::new("io_error", code, msg)
}
pub fn invalid_argument(code: &str, msg: &str) -> PErr {
    PErr::new("invalid_argument", code, msg)
}
pub fn verification_failed(code: &str, msg: &str) -> PErr {
    PErr::new("verification_failed", code, msg)
}

fn err_json(e: &PErr) -> String {
    format!(
        "{{\"error\":{{\"code\":\"{}\",\"category\":\"{}\",\"message\":\"{}\"}}}}",
        json_escape(&e.code),
        json_escape(&e.category),
        json_escape(&e.message)
    )
}

fn err_json_spaced(e: &PErr) -> String {
    format!(
        "{{\"error\": {{\"code\": \"{}\", \"category\": \"{}\", \"message\": \"{}\"}}}}",
        json_escape(&e.code),
        json_escape(&e.category),
        json_escape(&e.message)
    )
}

fn json_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn xml_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

fn csv_escape(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

struct CheckResult {
    name: String,
    expected: String,
    actual: String,
    ok: bool,
}

// ===================== Number formatting =====================
fn fmt_duration(x: f64) -> String {
    format!("{:.6}", x)
}

fn trim_trailing_zeros(s: &str) -> String {
    if !s.contains('.') {
        return s.to_string();
    }
    let mut s = s.trim_end_matches('0').to_string();
    if s.ends_with('.') {
        s.push('0');
    }
    s
}

fn fmt_num2(x: f64) -> String {
    trim_trailing_zeros(&format!("{:.2}", x))
}

fn fmt_num1(x: f64) -> String {
    trim_trailing_zeros(&format!("{:.1}", x))
}

fn opt_num2_json(v: Option<f64>) -> String {
    match v {
        Some(x) => fmt_num2(x),
        None => "null".to_string(),
    }
}

fn opt_num1_json(v: Option<f64>) -> String {
    match v {
        Some(x) => fmt_num1(x),
        None => "null".to_string(),
    }
}

fn opt_num2_csv(v: Option<f64>) -> String {
    match v {
        Some(x) => fmt_num2(x),
        None => "".to_string(),
    }
}

fn opt_num1_csv(v: Option<f64>) -> String {
    match v {
        Some(x) => fmt_num1(x),
        None => "".to_string(),
    }
}

fn xml_attr_opt_num(name: &str, v: Option<f64>, one_decimal: bool) -> String {
    match v {
        Some(x) => format!(
            " {}=\"{}\"",
            name,
            if one_decimal { fmt_num1(x) } else { fmt_num2(x) }
        ),
        None => String::new(),
    }
}

// ===================== WAV loading =====================
struct WavInfo {
    audio_format: u16,
    bits_per_sample: u16,
    channels: u16,
    sample_rate: u32,
    block_align: u16,
    codec_name: String,
    samples: Vec<f64>,
    samples_per_channel_decoded: u64,
    samples_per_channel_header: u64,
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

fn parse_wav(data: &[u8]) -> R<WavInfo> {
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
            "channels > 2 are not supported in loudness v0.1",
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

// ===================== Loudness measurement =====================
struct Measurement {
    integrated_lufs: Option<f64>,
    true_peak_dbtp: Option<f64>,
    sample_peak_dbfs: Option<f64>,
    lra_lu: Option<f64>,
    momentary_max_lufs: Option<f64>,
    shortterm_max_lufs: Option<f64>,
    note: Option<String>,
}

struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}

impl Biquad {
    fn new(b0: f64, b1: f64, b2: f64, a1: f64, a2: f64) -> Self {
        Biquad {
            b0,
            b1,
            b2,
            a1,
            a2,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1
            - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

struct Biquad2 {
    b0: f64,
    b1: f64,
    b2: f64,
    a0: f64,
    a1: f64,
    a2: f64,
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}

impl Biquad2 {
    fn process(&mut self, x: f64) -> f64 {
        let y = (self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1
            - self.a2 * self.y2)
            / self.a0;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

fn k_weight_filters(fs: f64) -> (Biquad, Biquad2) {
    let pi = std::f64::consts::PI;

    let f0 = 1681.974450955533;
    let g = 3.999843853973347;
    let q = 0.7071752369554196;
    let k = (pi * f0 / fs).tan();
    let vh = 10f64.powf(g / 20.0);
    let vb = vh.powf(0.4996667741545416);
    let a0 = 1.0 + k / q + k * k;
    let b0 = (vh + vb * k / q + k * k) / a0;
    let b1 = 2.0 * (k * k - vh) / a0;
    let b2 = (vh - vb * k / q + k * k) / a0;
    let a1 = 2.0 * (k * k - 1.0) / a0;
    let a2 = (1.0 - k / q + k * k) / a0;
    let stage1 = Biquad::new(b0, b1, b2, a1, a2);

    let f0b = 38.13547087602444;
    let qb = 0.5003270373238773;
    let kb = (pi * f0b / fs).tan();
    let b0b = 1.0;
    let b1b = -2.0;
    let b2b = 1.0;
    let a0b = 1.0 + kb / qb + kb * kb;
    let a1b = 2.0 * (kb * kb - 1.0);
    let a2b = 1.0 - kb / qb + kb * kb;
    let stage2 = Biquad2 {
        b0: b0b,
        b1: b1b,
        b2: b2b,
        a0: a0b,
        a1: a1b,
        a2: a2b,
        x1: 0.0,
        x2: 0.0,
        y1: 0.0,
        y2: 0.0,
    };

    (stage1, stage2)
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    let n = sorted.len();
    if n == 1 {
        return sorted[0];
    }
    let idx = p / 100.0 * (n as f64 - 1.0);
    let lo = idx.floor() as usize;
    let hi = idx.ceil() as usize;
    if lo == hi {
        return sorted[lo];
    }
    let frac = idx - lo as f64;
    sorted[lo] + (sorted[hi] - sorted[lo]) * frac
}

fn sinc(t: f64) -> f64 {
    if t == 0.0 {
        1.0
    } else {
        (std::f64::consts::PI * t).sin() / (std::f64::consts::PI * t)
    }
}

fn blackman(w: f64) -> f64 {
    0.42 - 0.5 * (2.0 * std::f64::consts::PI * w).cos() + 0.08 * (4.0 * std::f64::consts::PI * w).cos()
}

fn true_peak_oversample(samples: &[f64], channels: usize, n_per_channel: usize) -> f64 {
    let mut max_abs = 0.0f64;
    for ch in 0..channels {
        let get = |n: isize| -> f64 {
            if n < 0 || n as usize >= n_per_channel {
                0.0
            } else {
                samples[n as usize * channels + ch]
            }
        };
        for n in 0..n_per_channel as isize {
            let x = get(n);
            if x.abs() > max_abs {
                max_abs = x.abs();
            }
            for p in 1..=3 {
                let frac = p as f64 / 4.0;
                let mut y = 0.0;
                for k in -15..=16 {
                    let xk = get(n + k);
                    if xk == 0.0 {
                        continue;
                    }
                    let t = k as f64 - frac;
                    let w = t / 32.0 + 0.5;
                    y += xk * sinc(t) * blackman(w);
                }
                if y.abs() > max_abs {
                    max_abs = y.abs();
                }
            }
        }
    }
    max_abs
}

fn measure(samples: &[f64], channels: usize, sample_rate: u32) -> Measurement {
    if samples.is_empty() {
        return Measurement {
            integrated_lufs: None,
            true_peak_dbtp: None,
            sample_peak_dbfs: None,
            lra_lu: None,
            momentary_max_lufs: None,
            shortterm_max_lufs: None,
            note: Some("no audio samples present".to_string()),
        };
    }

    if samples.iter().all(|&s| s == 0.0) {
        return Measurement {
            integrated_lufs: None,
            true_peak_dbtp: None,
            sample_peak_dbfs: None,
            lra_lu: None,
            momentary_max_lufs: None,
            shortterm_max_lufs: None,
            note: Some("input is digital silence; loudness is not measurable".to_string()),
        };
    }

    let fs = sample_rate as f64;
    let n_per_channel = samples.len() / channels;

    let mut filtered: Vec<Vec<f64>> = vec![Vec::with_capacity(n_per_channel); channels];
    for ch in 0..channels {
        let (mut s1, mut s2) = k_weight_filters(fs);
        for i in 0..n_per_channel {
            let x = samples[i * channels + ch];
            let y1 = s1.process(x);
            let y2 = s2.process(y1);
            filtered[ch].push(y2);
        }
    }

    let weights: Vec<f64> = if channels == 1 {
        vec![1.0]
    } else {
        vec![1.0, 1.0]
    };

    let block_len = (0.400 * fs).round() as usize;
    let hop = (0.100 * fs).round() as usize;

    let mut block_zs: Vec<f64> = Vec::new();
    let mut block_ls: Vec<f64> = Vec::new();

    if block_len > 0 && n_per_channel >= block_len {
        let mut start = 0usize;
        while start + block_len <= n_per_channel {
            let mut z = 0.0;
            for ch in 0..channels {
                let mut sum_sq = 0.0;
                for i in start..start + block_len {
                    let v = filtered[ch][i];
                    sum_sq += v * v;
                }
                let mean_sq = sum_sq / block_len as f64;
                z += weights[ch] * mean_sq;
            }
            block_zs.push(z);
            let l = if z > 0.0 {
                -0.691 + 10.0 * z.log10()
            } else {
                f64::NEG_INFINITY
            };
            block_ls.push(l);
            if hop == 0 {
                break;
            }
            start += hop;
        }
    } else {
        let mut z = 0.0;
        for ch in 0..channels {
            let mut sum_sq = 0.0;
            for i in 0..n_per_channel {
                let v = filtered[ch][i];
                sum_sq += v * v;
            }
            let mean_sq = if n_per_channel > 0 {
                sum_sq / n_per_channel as f64
            } else {
                0.0
            };
            z += weights[ch] * mean_sq;
        }
        block_zs.push(z);
        let l = if z > 0.0 {
            -0.691 + 10.0 * z.log10()
        } else {
            f64::NEG_INFINITY
        };
        block_ls.push(l);
    }

    let abs_gated: Vec<f64> = block_zs
        .iter()
        .zip(block_ls.iter())
        .filter(|(_, l)| **l > -70.0)
        .map(|(z, _)| *z)
        .collect();

    let (integrated, note, l_abs_opt): (Option<f64>, Option<String>, Option<f64>) =
        if abs_gated.is_empty() {
            (
                None,
                Some("all blocks at or below the -70 LUFS absolute gate".to_string()),
                None,
            )
        } else {
            let mean_abs = abs_gated.iter().sum::<f64>() / abs_gated.len() as f64;
            let l_abs = -0.691 + 10.0 * mean_abs.log10();
            let threshold = l_abs - 10.0;
            let final_set: Vec<f64> = block_zs
                .iter()
                .zip(block_ls.iter())
                .filter(|(_, l)| **l > -70.0 && **l > threshold)
                .map(|(z, _)| *z)
                .collect();
            if final_set.is_empty() {
                (
                    None,
                    Some("all blocks at or below the -70 LUFS absolute gate".to_string()),
                    Some(l_abs),
                )
            } else {
                let mean_final = final_set.iter().sum::<f64>() / final_set.len() as f64;
                let integ = -0.691 + 10.0 * mean_final.log10();
                (Some(integ), None, Some(l_abs))
            }
        };

    let momentary_max = {
        let m = block_ls
            .iter()
            .cloned()
            .filter(|l| l.is_finite())
            .fold(f64::NEG_INFINITY, f64::max);
        if m.is_finite() {
            Some(m)
        } else {
            None
        }
    };

    let window = (3.0 * fs).round() as usize;
    let mut st_values: Vec<f64> = Vec::new();
    if window > 0 && n_per_channel >= window {
        let mut start = 0usize;
        while start + window <= n_per_channel {
            let mut z = 0.0;
            for ch in 0..channels {
                let mut sum_sq = 0.0;
                for i in start..start + window {
                    let v = filtered[ch][i];
                    sum_sq += v * v;
                }
                let mean_sq = sum_sq / window as f64;
                z += weights[ch] * mean_sq;
            }
            let st = if z > 0.0 {
                -0.691 + 10.0 * z.log10()
            } else {
                f64::NEG_INFINITY
            };
            st_values.push(st);
            if hop == 0 {
                break;
            }
            start += hop;
        }
    }

    let shortterm_max = {
        let m = st_values
            .iter()
            .cloned()
            .filter(|s| s.is_finite())
            .fold(f64::NEG_INFINITY, f64::max);
        if m.is_finite() {
            Some(m)
        } else {
            None
        }
    };

    let lra = if let Some(l_abs) = l_abs_opt {
        let thr = l_abs - 20.0;
        let mut gated: Vec<f64> = st_values
            .iter()
            .cloned()
            .filter(|s| *s > -70.0 && *s > thr)
            .collect();
        if gated.is_empty() {
            None
        } else {
            gated.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let p10 = percentile(&gated, 10.0);
            let p95 = percentile(&gated, 95.0);
            Some(p95 - p10)
        }
    } else {
        None
    };

    let peak = samples.iter().fold(0.0f64, |a, &x| a.max(x.abs()));
    let sample_peak_dbfs = if peak > 0.0 {
        Some(20.0 * peak.log10())
    } else {
        None
    };

    let true_peak_linear = true_peak_oversample(samples, channels, n_per_channel);
    let true_peak_dbtp = Some(20.0 * true_peak_linear.log10());

    Measurement {
        integrated_lufs: integrated,
        true_peak_dbtp,
        sample_peak_dbfs,
        lra_lu: lra,
        momentary_max_lufs: momentary_max,
        shortterm_max_lufs: shortterm_max,
        note,
    }
}

// ===================== Silence scanning =====================
fn is_silent(samples: &[f64], channels: usize, frame: usize, amp: f64) -> bool {
    for c in 0..channels {
        if samples[frame * channels + c].abs() > amp {
            return false;
        }
    }
    true
}

fn frame_peak(samples: &[f64], channels: usize, frame: usize) -> f64 {
    let mut m = 0.0f64;
    for c in 0..channels {
        let a = samples[frame * channels + c].abs();
        if a > m {
            m = a;
        }
    }
    m
}

fn amp_to_dbfs(p: f64) -> Option<f64> {
    if p == 0.0 {
        None
    } else {
        Some(20.0 * p.log10())
    }
}

fn scan_primary(
    samples: &[f64],
    channels: usize,
    frames: usize,
    amp: f64,
    min_samples: u64,
) -> Vec<(u64, u64, f64)> {
    let mut segments = Vec::new();
    let mut run_start: Option<usize> = None;
    let mut run_peak = 0.0f64;
    for i in 0..frames {
        if is_silent(samples, channels, i, amp) {
            if run_start.is_none() {
                run_start = Some(i);
                run_peak = 0.0;
            }
            let p = frame_peak(samples, channels, i);
            if p > run_peak {
                run_peak = p;
            }
        } else if let Some(s) = run_start {
            let len = (i - s) as u64;
            if len >= min_samples {
                segments.push((s as u64, i as u64, run_peak));
            }
            run_start = None;
        }
    }
    if let Some(s) = run_start {
        let len = (frames - s) as u64;
        if len >= min_samples {
            segments.push((s as u64, frames as u64, run_peak));
        }
    }
    segments
}

fn scan_blockwise(
    samples: &[f64],
    channels: usize,
    frames: usize,
    amp: f64,
    min_samples: u64,
) -> Vec<(u64, u64)> {
    const BLOCK: usize = 1024;
    let mut segments = Vec::new();
    let mut run_start: Option<usize> = None;
    let mut i = 0usize;
    while i < frames {
        let block_end = std::cmp::min(i + BLOCK, frames);
        let mut all_silent = true;
        let mut any_silent = false;
        for j in i..block_end {
            if is_silent(samples, channels, j, amp) {
                any_silent = true;
            } else {
                all_silent = false;
            }
        }
        if all_silent {
            if run_start.is_none() {
                run_start = Some(i);
            }
        } else if !any_silent {
            if let Some(s) = run_start {
                let len = (i - s) as u64;
                if len >= min_samples {
                    segments.push((s as u64, i as u64));
                }
                run_start = None;
            }
        } else {
            for j in i..block_end {
                if is_silent(samples, channels, j, amp) {
                    if run_start.is_none() {
                        run_start = Some(j);
                    }
                } else if let Some(s) = run_start {
                    let len = (j - s) as u64;
                    if len >= min_samples {
                        segments.push((s as u64, j as u64));
                    }
                    run_start = None;
                }
            }
        }
        i = block_end;
    }
    if let Some(s) = run_start {
        let len = (frames - s) as u64;
        if len >= min_samples {
            segments.push((s as u64, frames as u64));
        }
    }
    segments
}

// ===================== probe implementation (info section) =====================

mod probe_impl {
    #![allow(dead_code, unused_imports)]
    use std::fmt::Write as FmtWrite;


#[derive(Debug)]
pub struct PErr {
    pub code: &'static str,
    pub category: &'static str,
    pub message: String,
}

impl PErr {
    fn new(category: &'static str, code: &'static str, message: impl Into<String>) -> Self {
        PErr {
            code,
            category,
            message: message.into(),
        }
    }
}

type R<T> = Result<T, PErr>;

fn corrupt(code: &'static str, msg: impl Into<String>) -> PErr {
    PErr::new("corrupt_file", code, msg)
}

fn unsupported() -> PErr {
    PErr::new(
        "unsupported_format",
        "unsupported_format",
        "unsupported or unrecognized media format",
    )
}

fn io_err(e: &std::io::Error, path: &str) -> PErr {
    if e.kind() == std::io::ErrorKind::NotFound {
        PErr::new(
            "io_error",
            "file_not_found",
            format!("file not found: {}", path),
        )
    } else {
        PErr::new("io_error", "io_error", format!("io error: {}", e))
    }
}

fn err_json(e: &PErr) -> String {
    format!(
        "{{\"error\":{{\"code\":\"{}\",\"category\":\"{}\",\"message\":\"{}\"}}}}",
        json_escape(e.code),
        json_escape(e.category),
        json_escape(&e.message)
    )
}

// ===================== Data model =====================

#[derive(Default, Clone)]
pub struct Stream {
    pub index: usize,
    pub codec_name: String,
    pub codec_type: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub avg_frame_rate: Option<f64>,
    pub sample_rate: Option<u32>,
    pub channels: Option<u32>,
    pub bit_rate: Option<i64>,
    pub duration: Option<f64>,
}

pub struct FormatInfo {
    pub format_name: String,
    pub duration: Option<f64>,
    pub size: u64,
    pub bit_rate: Option<i64>,
}

pub enum FieldVal {
    Str(String),
    Int(i64),
    Num(String),
}

pub fn fieldval_plain(v: &FieldVal) -> String {
    match v {
        FieldVal::Str(s) => s.clone(),
        FieldVal::Int(i) => i.to_string(),
        FieldVal::Num(s) => s.clone(),
    }
}

pub fn fieldval_json(v: &FieldVal) -> String {
    match v {
        FieldVal::Str(s) => format!("\"{}\"", json_escape(s)),
        FieldVal::Int(i) => i.to_string(),
        FieldVal::Num(s) => s.clone(),
    }
}

fn fmt_duration(x: f64) -> String {
    format!("{:.6}", x)
}

fn fmt_fps(x: f64) -> String {
    let r = (x * 1000.0).round() / 1000.0;
    let s = format!("{:.3}", r);
    let trimmed = s.trim_end_matches('0');
    let trimmed = trimmed.trim_end_matches('.');
    if trimmed.is_empty() {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn stream_fields(s: &Stream) -> Vec<(&'static str, Option<FieldVal>)> {
    vec![
        ("index", Some(FieldVal::Int(s.index as i64))),
        ("codec_name", Some(FieldVal::Str(s.codec_name.clone()))),
        ("codec_type", Some(FieldVal::Str(s.codec_type.clone()))),
        ("width", s.width.map(|v| FieldVal::Int(v as i64))),
        ("height", s.height.map(|v| FieldVal::Int(v as i64))),
        (
            "avg_frame_rate",
            s.avg_frame_rate.map(|v| FieldVal::Num(fmt_fps(v))),
        ),
        ("sample_rate", s.sample_rate.map(|v| FieldVal::Int(v as i64))),
        ("channels", s.channels.map(|v| FieldVal::Int(v as i64))),
        ("bit_rate", s.bit_rate.map(FieldVal::Int)),
        (
            "duration",
            s.duration.map(|v| FieldVal::Num(fmt_duration(v))),
        ),
    ]
}

pub fn format_fields(f: &FormatInfo) -> Vec<(&'static str, Option<FieldVal>)> {
    vec![
        ("format_name", Some(FieldVal::Str(f.format_name.clone()))),
        (
            "duration",
            f.duration.map(|v| FieldVal::Num(fmt_duration(v))),
        ),
        ("size", Some(FieldVal::Int(f.size as i64))),
        ("bit_rate", f.bit_rate.map(FieldVal::Int)),
    ]
}

// ===================== Escaping =====================

fn json_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

fn xml_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

fn csv_escape(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

// ===================== Serializers =====================

fn render_json(streams: &[Stream], fmt: &FormatInfo) -> String {
    let mut out = String::new();
    out.push_str("{\n");
    out.push_str("  \"streams\": [\n");
    for (i, s) in streams.iter().enumerate() {
        out.push_str("    {\n");
        let present: Vec<_> = stream_fields(s)
            .into_iter()
            .filter(|(_, v)| v.is_some())
            .collect();
        for (j, (k, v)) in present.iter().enumerate() {
            out.push_str(&format!(
                "      \"{}\": {}",
                k,
                fieldval_json(v.as_ref().unwrap())
            ));
            if j + 1 < present.len() {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str("    }");
        if i + 1 < streams.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("  ],\n");
    out.push_str("  \"format\": {\n");
    let present: Vec<_> = format_fields(fmt)
        .into_iter()
        .filter(|(_, v)| v.is_some())
        .collect();
    for (j, (k, v)) in present.iter().enumerate() {
        out.push_str(&format!(
            "    \"{}\": {}",
            k,
            fieldval_json(v.as_ref().unwrap())
        ));
        if j + 1 < present.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("  }\n");
    out.push_str("}\n");
    out
}

fn render_xml(streams: &[Stream], fmt: &FormatInfo) -> String {
    let mut out = String::new();
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str("<omva>\n");
    out.push_str("    <streams>\n");
    for s in streams {
        out.push_str("        <stream");
        for (k, v) in stream_fields(s).into_iter().filter_map(|(k, v)| v.map(|v| (k, v))) {
            out.push_str(&format!(" {}=\"{}\"", k, xml_escape(&fieldval_plain(&v))));
        }
        out.push_str("/>\n");
    }
    out.push_str("    </streams>\n");
    out.push_str("    <format");
    for (k, v) in format_fields(fmt).into_iter().filter_map(|(k, v)| v.map(|v| (k, v))) {
        out.push_str(&format!(" {}=\"{}\"", k, xml_escape(&fieldval_plain(&v))));
    }
    out.push_str("/>\n");
    out.push_str("</omva>\n");
    out
}

fn render_csv(streams: &[Stream], fmt: &FormatInfo) -> String {
    let mut out = String::new();
    for s in streams {
        let mut cols = vec!["stream".to_string()];
        for (_, v) in stream_fields(s) {
            cols.push(match v {
                Some(fv) => fieldval_plain(&fv),
                None => String::new(),
            });
        }
        out.push_str(
            &cols
                .iter()
                .map(|c| csv_escape(c))
                .collect::<Vec<_>>()
                .join(","),
        );
        out.push('\n');
    }
    let mut cols = vec!["format".to_string()];
    for (_, v) in format_fields(fmt) {
        cols.push(match v {
            Some(fv) => fieldval_plain(&fv),
            None => String::new(),
        });
    }
    out.push_str(
        &cols
            .iter()
            .map(|c| csv_escape(c))
            .collect::<Vec<_>>()
            .join(","),
    );
    out.push('\n');
    out
}

// ===================== Binary read helpers =====================

fn ru16(d: &[u8], p: usize) -> R<u16> {
    if p + 2 > d.len() {
        return Err(corrupt("truncated", "unexpected end of file"));
    }
    Ok(u16::from_be_bytes([d[p], d[p + 1]]))
}
fn ru32(d: &[u8], p: usize) -> R<u32> {
    if p + 4 > d.len() {
        return Err(corrupt("truncated", "unexpected end of file"));
    }
    Ok(u32::from_be_bytes([d[p], d[p + 1], d[p + 2], d[p + 3]]))
}
fn ru64(d: &[u8], p: usize) -> R<u64> {
    if p + 8 > d.len() {
        return Err(corrupt("truncated", "unexpected end of file"));
    }
    let mut a = [0u8; 8];
    a.copy_from_slice(&d[p..p + 8]);
    Ok(u64::from_be_bytes(a))
}

// ===================== MP4 / MOV =====================

type BoxRec = ([u8; 4], usize, usize);

fn parse_boxes(d: &[u8], start: usize, end: usize) -> R<Vec<BoxRec>> {
    if end > d.len() || start > end {
        return Err(corrupt("truncated", "box range beyond eof"));
    }
    let mut out = Vec::new();
    let mut pos = start;
    while pos + 8 <= end {
        let size32 = ru32(d, pos)?;
        let typ = [d[pos + 4], d[pos + 5], d[pos + 6], d[pos + 7]];
        let (hdr, bs): (usize, u64) = if size32 == 1 {
            if pos + 16 > end {
                return Err(corrupt("truncated", "box64 header truncated"));
            }
            (16, ru64(d, pos + 8)?)
        } else if size32 == 0 {
            (8, (end - pos) as u64)
        } else {
            (8, size32 as u64)
        };
        if bs < hdr as u64 {
            return Err(corrupt("invalid_header", "invalid box size"));
        }
        let box_end = pos as u64 + bs;
        if box_end > end as u64 {
            return Err(corrupt("truncated", "box runs past end of range"));
        }
        let cs = pos + hdr;
        let ce = box_end as usize;
        out.push((typ, cs, ce));
        pos = ce;
    }
    Ok(out)
}

fn find_box(boxes: &[BoxRec], name: &[u8; 4]) -> Option<(usize, usize)> {
    boxes.iter().find(|b| &b.0 == name).map(|b| (b.1, b.2))
}
fn find_all(boxes: &[BoxRec], name: &[u8; 4]) -> Vec<(usize, usize)> {
    boxes
        .iter()
        .filter(|b| &b.0 == name)
        .map(|b| (b.1, b.2))
        .collect()
}

fn parse_time_header(d: &[u8], cs: usize, ce: usize) -> R<(u64, u64)> {
    if cs >= ce {
        return Err(corrupt("truncated", "header too small"));
    }
    let version = d[cs];
    if version == 1 {
        if cs + 32 > ce {
            return Err(corrupt("truncated", "v1 time header truncated"));
        }
        let ts = ru32(d, cs + 20)? as u64;
        let dur = ru64(d, cs + 24)?;
        Ok((ts, dur))
    } else {
        if cs + 20 > ce {
            return Err(corrupt("truncated", "v0 time header truncated"));
        }
        let ts = ru32(d, cs + 12)? as u64;
        let dur = ru32(d, cs + 16)? as u64;
        Ok((ts, dur))
    }
}

fn parse_tkhd(d: &[u8], cs: usize, ce: usize) -> R<(u32, u32)> {
    if cs >= ce {
        return Err(corrupt("truncated", "tkhd too small"));
    }
    let version = d[cs];
    let width_off = if version == 1 { 88 } else { 76 };
    if cs + width_off + 8 > ce {
        return Err(corrupt("truncated", "tkhd truncated"));
    }
    let w = ru32(d, cs + width_off)? >> 16;
    let h = ru32(d, cs + width_off + 4)? >> 16;
    Ok((w, h))
}

fn parse_hdlr(d: &[u8], cs: usize, ce: usize) -> R<[u8; 4]> {
    if cs + 12 > ce {
        return Err(corrupt("truncated", "hdlr truncated"));
    }
    Ok([d[cs + 8], d[cs + 9], d[cs + 10], d[cs + 11]])
}

fn parse_stsd_first_entry(d: &[u8], cs: usize, ce: usize) -> R<(usize, usize, [u8; 4])> {
    if cs + 8 > ce {
        return Err(corrupt("truncated", "stsd truncated"));
    }
    let entry_count = ru32(d, cs + 4)?;
    if entry_count == 0 {
        return Err(corrupt("missing_required_box", "stsd has no entries"));
    }
    let entry_start = cs + 8;
    if entry_start + 8 > ce {
        return Err(corrupt("truncated", "stsd entry truncated"));
    }
    let esize = ru32(d, entry_start)? as usize;
    let fourcc = [
        d[entry_start + 4],
        d[entry_start + 5],
        d[entry_start + 6],
        d[entry_start + 7],
    ];
    if esize < 8 || entry_start + esize > ce {
        return Err(corrupt("truncated", "stsd entry runs past end"));
    }
    Ok((entry_start, entry_start + esize, fourcc))
}

fn parse_video_entry_dims(d: &[u8], es: usize, ee: usize) -> Option<(u32, u32)> {
    if es + 36 > ee {
        return None;
    }
    let w = ru16(d, es + 32).ok()? as u32;
    let h = ru16(d, es + 34).ok()? as u32;
    Some((w, h))
}

fn parse_audio_entry(d: &[u8], es: usize, ee: usize) -> Option<(u32, u32)> {
    let version = ru16(d, es + 16).ok()?;
    if version == 2 {
        // QuickTime SoundDescriptionV2: Float64 sample rate at +42, u32 channels at +50.
        if es + 54 > ee {
            return None;
        }
        let bytes: [u8; 8] = d[es + 42..es + 50].try_into().ok()?;
        let rate = f64::from_be_bytes(bytes);
        if !(rate > 0.0) || rate > u32::MAX as f64 {
            return None;
        }
        let ch = ru32(d, es + 50).ok()?;
        Some((ch, rate as u32))
    } else {
        // Version 0/1 layout: u16 channels at +24, 16.16 fixed-point sample rate at +32.
        if es + 36 > ee {
            return None;
        }
        let ch = ru16(d, es + 24).ok()? as u32;
        let sr = ru32(d, es + 32).ok()? >> 16;
        Some((ch, sr))
    }
}

fn parse_stts_total(d: &[u8], cs: usize, ce: usize) -> R<u64> {
    if cs + 8 > ce {
        return Err(corrupt("truncated", "stts truncated"));
    }
    let count = ru32(d, cs + 4)?;
    let mut pos = cs + 8;
    let mut total: u64 = 0;
    for _ in 0..count {
        if pos + 8 > ce {
            return Err(corrupt("truncated", "stts entries truncated"));
        }
        let sc = ru32(d, pos)?;
        total += sc as u64;
        pos += 8;
    }
    Ok(total)
}


fn parse_stts_duration(d: &[u8], cs: usize, ce: usize) -> R<u64> {
    if cs + 8 > ce {
        return Err(corrupt("truncated", "stts truncated"));
    }
    let count = ru32(d, cs + 4)?;
    let mut pos = cs + 8;
    let mut total: u64 = 0;
    for _ in 0..count {
        if pos + 8 > ce {
            return Err(corrupt("truncated", "stts entries truncated"));
        }
        let sc = ru32(d, pos)?;
        let delta = ru32(d, pos + 4)?;
        total += sc as u64 * delta as u64;
        pos += 8;
    }
    Ok(total)
}

fn parse_elst(d: &[u8], cs: usize, ce: usize) -> R<u64> {
    if cs + 8 > ce {
        return Err(corrupt("truncated", "elst truncated"));
    }
    let version = d[cs];
    let count = ru32(d, cs + 4)?;
    let mut pos = cs + 8;
    let mut total: u64 = 0;
    for _ in 0..count {
        if version == 1 {
            if pos + 20 > ce {
                return Err(corrupt("truncated", "elst entries truncated"));
            }
            let seg_dur = ru64(d, pos)?;
            let media_time = ru64(d, pos + 8)? as i64;
            if media_time >= 0 {
                total += seg_dur;
            }
            pos += 20;
        } else {
            if pos + 12 > ce {
                return Err(corrupt("truncated", "elst entries truncated"));
            }
            let seg_dur = ru32(d, pos)? as u64;
            let media_time = ru32(d, pos + 4)? as i32;
            if media_time >= 0 {
                total += seg_dur;
            }
            pos += 12;
        }
    }
    Ok(total)
}
fn parse_stsz_total(d: &[u8], cs: usize, ce: usize) -> R<u64> {
    if cs + 12 > ce {
        return Err(corrupt("truncated", "stsz truncated"));
    }
    let sample_size = ru32(d, cs + 4)?;
    let sample_count = ru32(d, cs + 8)?;
    if sample_size != 0 {
        return Ok(sample_size as u64 * sample_count as u64);
    }
    let mut pos = cs + 12;
    let mut total: u64 = 0;
    for _ in 0..sample_count {
        if pos + 4 > ce {
            return Err(corrupt("truncated", "stsz entries truncated"));
        }
        total += ru32(d, pos)? as u64;
        pos += 4;
    }
    Ok(total)
}

fn find_subslice(h: &[u8], n: &[u8]) -> Option<usize> {
    if n.len() > h.len() {
        return None;
    }
    for i in 0..=(h.len() - n.len()) {
        if &h[i..i + n.len()] == n {
            return Some(i);
        }
    }
    None
}

fn scan_for_tag4(data: &[u8]) -> Option<u8> {
    let mut i = 0;
    while i < data.len() {
        if data[i] == 0x04 {
            let mut j = i + 1;
            let mut cnt = 0;
            loop {
                if j >= data.len() || cnt >= 4 {
                    break;
                }
                let more = data[j] & 0x80 != 0;
                j += 1;
                cnt += 1;
                if !more {
                    break;
                }
            }
            if j < data.len() {
                return Some(data[j]);
            }
        }
        i += 1;
    }
    None
}

fn find_esds_object_type(data: &[u8]) -> Option<u8> {
    let pos = find_subslice(data, b"esds")?;
    let start = pos + 4;
    if start + 4 > data.len() {
        return None;
    }
    let payload = &data[start + 4..];
    scan_for_tag4(payload)
}

fn fourcc_to_string(f: &[u8; 4]) -> String {
    String::from_utf8_lossy(f).trim().to_lowercase()
}

fn map_video_codec(f: &str) -> String {
    match f {
        "avc1" => "h264".to_string(),
        "hev1" | "hvc1" => "hevc".to_string(),
        "av01" => "av1".to_string(),
        "mp4v" => "mpeg4".to_string(),
        "vp09" => "vp9".to_string(),
        other => other.to_string(),
    }
}

fn map_audio_codec(f: &str) -> String {
    match f {
        "mp4a" => "aac".to_string(),
        "ac-3" => "ac3".to_string(),
        "ec-3" => "eac3".to_string(),
        other => other.to_string(),
    }
}

fn looks_like_mp4(data: &[u8]) -> bool {
    let mut pos = 0usize;
    let mut count = 0;
    let known: &[&[u8]] = &[
        b"ftyp", b"moov", b"mdat", b"free", b"skip", b"wide", b"pnot", b"uuid", b"meta",
    ];
    while pos + 8 <= data.len() && count < 8 {
        let size32 = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]);
        let typ = &data[pos + 4..pos + 8];
        if known.contains(&typ) {
            return true;
        }
        let (hdr, bs): (u64, u64) = if size32 == 1 {
            if pos + 16 > data.len() {
                return false;
            }
            let mut a = [0u8; 8];
            a.copy_from_slice(&data[pos + 8..pos + 16]);
            (16, u64::from_be_bytes(a))
        } else if size32 == 0 {
            break;
        } else {
            (8, size32 as u64)
        };
        if bs < hdr {
            return false;
        }
        pos += bs as usize;
        count += 1;
    }
    false
}

pub fn parse_mp4(d: &[u8]) -> R<(Vec<Stream>, FormatInfo)> {
    let top = parse_boxes(d, 0, d.len())?;
    let moov =
        find_box(&top, b"moov").ok_or_else(|| corrupt("missing_required_box", "moov box not found"))?;
    let moov_boxes = parse_boxes(d, moov.0, moov.1)?;

    let mut format_duration: Option<f64> = None;
    let mut movie_timescale: u64 = 0;
    if let Some((cs, ce)) = find_box(&moov_boxes, b"mvhd") {
        let (ts, dur) = parse_time_header(d, cs, ce)?;
        movie_timescale = ts;
        if ts > 0 && dur > 0 {
            format_duration = Some(dur as f64 / ts as f64);
        }
    }

    let traks = find_all(&moov_boxes, b"trak");
    let mut streams = Vec::new();
    let mut longest_track_dur = 0.0f64;

    for trak in &traks {
        let trak_boxes = parse_boxes(d, trak.0, trak.1)?;
        let mdia = match find_box(&trak_boxes, b"mdia") {
            Some(x) => x,
            None => continue,
        };
        let mdia_boxes = parse_boxes(d, mdia.0, mdia.1)?;
        let hdlr = match find_box(&mdia_boxes, b"hdlr") {
            Some(x) => x,
            None => continue,
        };
        let handler = parse_hdlr(d, hdlr.0, hdlr.1)?;
        let codec_type = if &handler == b"vide" {
            "video"
        } else if &handler == b"soun" {
            "audio"
        } else if &handler == b"text" {
            "subtitle"
        } else if &handler == b"subt" {
            "subtitle"
        } else if &handler == b"sbtl" {
            "subtitle"
        } else {
            "data"
        };
        let mdhd = match find_box(&mdia_boxes, b"mdhd") {
            Some(x) => x,
            None => continue,
        };
        let (mdhd_ts, mdhd_dur) = parse_time_header(d, mdhd.0, mdhd.1)?;
        let track_duration = if mdhd_ts > 0 {
            Some(mdhd_dur as f64 / mdhd_ts as f64)
        } else {
            None
        };

        let minf = match find_box(&mdia_boxes, b"minf") {
            Some(x) => x,
            None => continue,
        };
        let minf_boxes = parse_boxes(d, minf.0, minf.1)?;
        let stbl = match find_box(&minf_boxes, b"stbl") {
            Some(x) => x,
            None => continue,
        };
        let stbl_boxes = parse_boxes(d, stbl.0, stbl.1)?;
        let stsd = find_box(&stbl_boxes, b"stsd");

        let mut width = None;
        let mut height = None;
        let mut sample_rate = None;
        let mut channels = None;
        let mut codec_name = String::from("unknown");

        if let Some((scs, sce)) = stsd {
            if let Ok((es, ee, fourcc)) = parse_stsd_first_entry(d, scs, sce) {
                let fourcc_str = fourcc_to_string(&fourcc);
                if codec_type == "video" {
                    codec_name = map_video_codec(&fourcc_str);
                    if let Some((w, h)) = parse_video_entry_dims(d, es, ee) {
                        width = Some(w);
                        height = Some(h);
                    }
                } else if codec_type == "audio" {
                    codec_name = map_audio_codec(&fourcc_str);
                    if let Some((ch, sr)) = parse_audio_entry(d, es, ee) {
                        channels = Some(ch);
                        sample_rate = Some(sr);
                    }
                    if fourcc_str == "mp4a" {
                        if let Some(ot) = find_esds_object_type(&d[es..ee]) {
                            codec_name = match ot {
                                0x40 => "aac".to_string(),
                                0x6B => "mp3".to_string(),
                                0x69 => "mp3".to_string(),
                                _ => codec_name,
                            };
                        }
                    }
                } else {
                    codec_name = fourcc_str;
                }
            }
        }

        if codec_type == "video" {
            if let Some((cs2, ce2)) = find_box(&trak_boxes, b"tkhd") {
                if let Ok((w, h)) = parse_tkhd(d, cs2, ce2) {
                    if w > 0 && h > 0 {
                        width = Some(w);
                        height = Some(h);
                    }
                }
            }
        }

        let mut stts_total_count: Option<u64> = None;
        let mut sample_duration: Option<f64> = track_duration;
        if let Some((cs2, ce2)) = find_box(&stbl_boxes, b"stts") {
            if let Ok(count) = parse_stts_total(d, cs2, ce2) {
                stts_total_count = Some(count);
            }
            if let Ok(dur_units) = parse_stts_duration(d, cs2, ce2) {
                if mdhd_ts > 0 {
                    sample_duration = Some(dur_units as f64 / mdhd_ts as f64);
                }
            }
        }

        let mut reported_duration = sample_duration;
        if let Some((ecs, ece)) = find_box(&trak_boxes, b"edts") {
            let edts_boxes = parse_boxes(d, ecs, ece)?;
            if let Some((lcs, lce)) = find_box(&edts_boxes, b"elst") {
                if let Ok(sum) = parse_elst(d, lcs, lce) {
                    if sum > 0 && movie_timescale > 0 {
                        reported_duration = Some(sum as f64 / movie_timescale as f64);
                    }
                }
            }
        }

        if let Some(rd) = reported_duration {
            if rd > longest_track_dur {
                longest_track_dur = rd;
            }
        }

        let mut avg_fps = None;
        if let (Some(count), Some(sd)) = (stts_total_count, sample_duration) {
            if sd > 0.0 {
                avg_fps = Some(count as f64 / sd);
            }
        }

        let mut bit_rate = None;
        if let Some((cs2, ce2)) = find_box(&stbl_boxes, b"stsz") {
            if let Ok(totalbytes) = parse_stsz_total(d, cs2, ce2) {
                if let Some(sd) = sample_duration {
                    if sd > 0.0 {
                        bit_rate = Some(((totalbytes as f64 * 8.0) / sd).round() as i64);
                    }
                }
            }
        }

        let mut s = Stream::default();
        s.index = streams.len();
        s.codec_type = codec_type.to_string();
        s.codec_name = codec_name;
        if codec_type == "video" {
            s.width = width;
            s.height = height;
            s.avg_frame_rate = avg_fps;
        } else if codec_type == "audio" {
            s.sample_rate = sample_rate;
            s.channels = channels;
        }
        s.bit_rate = bit_rate;
        s.duration = reported_duration;
        streams.push(s);
    }

    if format_duration.is_none() || format_duration == Some(0.0) {
        if longest_track_dur > 0.0 {
            format_duration = Some(longest_track_dur);
        }
    }

    let size = d.len() as u64;
    let fmt_bit_rate = format_duration.and_then(|dur| {
        if dur > 0.0 {
            Some(((size as f64 * 8.0) / dur).round() as i64)
        } else {
            None
        }
    });

    let fi = FormatInfo {
        format_name: "mov,mp4,m4a,3gp,3g2,mj2".to_string(),
        duration: format_duration,
        size,
        bit_rate: fmt_bit_rate,
    };
    Ok((streams, fi))
}
// ===================== MP3 =====================

struct Mp3Frame {
    offset: usize,
    version: u8, // 1=MPEG1, 2=MPEG2, 3=MPEG2.5
    bitrate_bps: u32,
    sample_rate: u32,
    channels: u32,
    samples_per_frame: u32,
    codec_name: String,
}

const V1L1: [u32; 16] = [
    0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448, 0,
];
const V1L2: [u32; 16] = [
    0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 0,
];
const V1L3: [u32; 16] = [
    0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
];
const V2L1: [u32; 16] = [
    0, 32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256, 0,
];
const V2L23: [u32; 16] = [
    0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0,
];

fn bitrate_table(version: u8, layer: u8, idx: u8) -> Option<u32> {
    let idx = idx as usize;
    let v = if version == 1 {
        match layer {
            1 => V1L1[idx],
            2 => V1L2[idx],
            3 => V1L3[idx],
            _ => return None,
        }
    } else {
        match layer {
            1 => V2L1[idx],
            2 | 3 => V2L23[idx],
            _ => return None,
        }
    };
    if v == 0 {
        None
    } else {
        Some(v)
    }
}

fn sample_rate_table(version: u8, idx: u8) -> Option<u32> {
    let idx = idx as usize;
    match version {
        1 => Some([44100u32, 48000, 32000][idx]),
        2 => Some([22050u32, 24000, 16000][idx]),
        3 => Some([11025u32, 12000, 8000][idx]),
        _ => None,
    }
}

fn parse_frame_header(d: &[u8], i: usize) -> Option<Mp3Frame> {
    if i + 4 > d.len() {
        return None;
    }
    let b1 = d[i + 1];
    let b2 = d[i + 2];
    let b3 = d[i + 3];
    let version_bits = (b1 >> 3) & 0x3;
    let layer_bits = (b1 >> 1) & 0x3;
    let version = match version_bits {
        0 => 3,
        2 => 2,
        3 => 1,
        _ => return None,
    };
    let layer = match layer_bits {
        1 => 3,
        2 => 2,
        3 => 1,
        _ => return None,
    };
    let bitrate_index = (b2 >> 4) & 0xF;
    let sr_index = (b2 >> 2) & 0x3;
    let padding = (b2 >> 1) & 0x1;
    if bitrate_index == 0 || bitrate_index == 15 {
        return None;
    }
    if sr_index == 3 {
        return None;
    }
    let channel_mode = (b3 >> 6) & 0x3;
    let channels = if channel_mode == 3 { 1 } else { 2 };
    let sample_rate = sample_rate_table(version, sr_index)?;
    let bitrate_kbps = bitrate_table(version, layer, bitrate_index)?;
    let bitrate_bps = bitrate_kbps * 1000;
    let samples_per_frame = match layer {
        1 => 384,
        2 => 1152,
        3 => {
            if version == 1 {
                1152
            } else {
                576
            }
        }
        _ => return None,
    };
    let frame_size: usize = if layer == 1 {
        ((12 * bitrate_bps / sample_rate + padding as u32) * 4) as usize
    } else {
        (144 * bitrate_bps / sample_rate + padding as u32) as usize
    };
    if frame_size < 4 {
        return None;
    }
    let codec_name = match layer {
        1 => "mp1",
        2 => "mp2",
        _ => "mp3",
    }
    .to_string();
    Some(Mp3Frame {
        offset: i,
        version,
        bitrate_bps,
        sample_rate,
        channels,
        samples_per_frame,
        codec_name,
    })
}

fn find_mp3_frame(d: &[u8], start: usize) -> Option<Mp3Frame> {
    let mut i = start;
    while i + 4 <= d.len() {
        if d[i] == 0xFF && (d[i + 1] & 0xE0) == 0xE0 {
            if let Some(f) = parse_frame_header(d, i) {
                return Some(f);
            }
        }
        i += 1;
    }
    None
}

fn synchsafe(b: &[u8]) -> u32 {
    ((b[0] as u32 & 0x7f) << 21)
        | ((b[1] as u32 & 0x7f) << 14)
        | ((b[2] as u32 & 0x7f) << 7)
        | (b[3] as u32 & 0x7f)
}

fn side_info_size(version: u8, channels: u32) -> usize {
    if version == 1 {
        if channels == 1 {
            17
        } else {
            32
        }
    } else {
        if channels == 1 {
            9
        } else {
            17
        }
    }
}

pub fn parse_mp3(d: &[u8]) -> R<(Vec<Stream>, FormatInfo)> {
    let mut tag_size = 0usize;
    if d.len() >= 10 && &d[0..3] == b"ID3" {
        let sz = synchsafe(&d[6..10]);
        let footer = if d[5] & 0x10 != 0 { 10 } else { 0 };
        tag_size = 10 + sz as usize + footer;
        if tag_size > d.len() {
            tag_size = d.len();
        }
    }
    let search_start = tag_size;
    let frame = find_mp3_frame(d, search_start)
        .ok_or_else(|| corrupt("no_audio_frames", "no valid mpeg audio frame found"))?;

    let side_info = side_info_size(frame.version, frame.channels);
    let xing_off = frame.offset + 4 + side_info;
    let mut xing_frames: Option<u32> = None;
    let mut xing_bytes: Option<u32> = None;
    let mut is_cbr_tag = false;
    let mut lame_offset: Option<usize> = None;

    if xing_off + 8 <= d.len() {
        let tagb = &d[xing_off..xing_off + 4];
        if tagb == b"Xing" || tagb == b"Info" {
            is_cbr_tag = tagb == b"Info";
            let flags = u32::from_be_bytes([
                d[xing_off + 4],
                d[xing_off + 5],
                d[xing_off + 6],
                d[xing_off + 7],
            ]);
            let mut p = xing_off + 8;
            if flags & 0x1 != 0 && p + 4 <= d.len() {
                xing_frames = Some(u32::from_be_bytes([d[p], d[p + 1], d[p + 2], d[p + 3]]));
                p += 4;
            }
            if flags & 0x2 != 0 && p + 4 <= d.len() {
                xing_bytes = Some(u32::from_be_bytes([d[p], d[p + 1], d[p + 2], d[p + 3]]));
                p += 4;
            }
            if flags & 0x4 != 0 {
                p += 100;
            }
            if flags & 0x8 != 0 {
                p += 4;
            }
            lame_offset = Some(p);
        }
    }

    let duration: f64;
    let bit_rate: i64;
    let fmt_bit_rate: i64;

    if let (Some(nf), Some(nb)) = (xing_frames, xing_bytes) {
        let total_samples: u64 = nf as u64 * frame.samples_per_frame as u64;
        let mut corrected_samples = total_samples;

        if let Some(loff) = lame_offset {
            if loff + 36 <= d.len() {
                let b21 = d[loff + 21];
                let b22 = d[loff + 22];
                let b23 = d[loff + 23];
                let delay = ((b21 as u32) << 4) | ((b22 as u32) >> 4);
                let padding = (((b22 as u32) & 0xF) << 8) | (b23 as u32);
                let total_delay_pad = (delay + padding) as u64;
                if total_delay_pad > 0 && total_delay_pad < total_samples {
                    corrected_samples = total_samples - total_delay_pad;
                }
            }
        }

        let dur = corrected_samples as f64 / frame.sample_rate as f64;
        duration = dur;

        if is_cbr_tag {
            bit_rate = frame.bitrate_bps as i64;
        } else {
            bit_rate = if dur > 0.0 {
                ((nb as f64 * 8.0) / dur).round() as i64
            } else {
                frame.bitrate_bps as i64
            };
        }

        fmt_bit_rate = if dur > 0.0 {
            ((d.len() as f64 * 8.0) / dur).round() as i64
        } else {
            bit_rate
        };
    } else {
        let remaining = d.len().saturating_sub(tag_size) as f64;
        duration = if frame.bitrate_bps > 0 {
            (remaining * 8.0) / (frame.bitrate_bps as f64)
        } else {
            0.0
        };
        bit_rate = frame.bitrate_bps as i64;
        fmt_bit_rate = frame.bitrate_bps as i64;
    }

    let mut s = Stream::default();
    s.index = 0;
    s.codec_type = "audio".to_string();
    s.codec_name = frame.codec_name.clone();
    s.sample_rate = Some(frame.sample_rate);
    s.channels = Some(frame.channels);
    s.bit_rate = Some(bit_rate);
    s.duration = Some(duration);

    let fi = FormatInfo {
        format_name: "mp3".to_string(),
        duration: Some(duration),
        size: d.len() as u64,
        bit_rate: Some(fmt_bit_rate),
    };
    Ok((vec![s], fi))
}
// ===================== WAV =====================

fn map_wav_codec(fmt: u16, bits: u16) -> String {
    match fmt {
        1 => match bits {
            8 => "pcm_u8",
            16 => "pcm_s16le",
            24 => "pcm_s24le",
            32 => "pcm_s32le",
            _ => "pcm_s16le",
        }
        .to_string(),
        3 => match bits {
            64 => "pcm_f64le",
            _ => "pcm_f32le",
        }
        .to_string(),
        6 => "alaw".to_string(),
        7 => "mulaw".to_string(),
        0x55 => "mp3".to_string(),
        _ => "unknown".to_string(),
    }
}

pub fn parse_wav(d: &[u8]) -> R<(Vec<Stream>, FormatInfo)> {
    if d.len() < 12 || &d[0..4] != b"RIFF" || &d[8..12] != b"WAVE" {
        return Err(corrupt("invalid_header", "not a valid wav file"));
    }
    let mut pos = 12usize;
    let mut fmt_data: Option<(u16, u16, u32, u32, u16, u16)> = None;
    let mut data_size: Option<u64> = None;

    while pos + 8 <= d.len() {
        let id = [d[pos], d[pos + 1], d[pos + 2], d[pos + 3]];
        let size = u32::from_le_bytes([d[pos + 4], d[pos + 5], d[pos + 6], d[pos + 7]]) as usize;
        let content_start = pos + 8;
        let content_end = content_start + size;
        if content_end > d.len() {
            return Err(corrupt("truncated", "wav chunk runs past eof"));
        }
        if &id == b"fmt " {
            if size < 16 {
                return Err(corrupt("truncated", "fmt chunk too small"));
            }
            let mut audio_format =
                u16::from_le_bytes([d[content_start], d[content_start + 1]]);
            let channels = u16::from_le_bytes([d[content_start + 2], d[content_start + 3]]);
            let sample_rate = u32::from_le_bytes([
                d[content_start + 4],
                d[content_start + 5],
                d[content_start + 6],
                d[content_start + 7],
            ]);
            let byte_rate = u32::from_le_bytes([
                d[content_start + 8],
                d[content_start + 9],
                d[content_start + 10],
                d[content_start + 11],
            ]);
            let block_align = u16::from_le_bytes([d[content_start + 12], d[content_start + 13]]);
            let bits_per_sample =
                u16::from_le_bytes([d[content_start + 14], d[content_start + 15]]);
            if audio_format == 0xFFFE && size >= 40 {
                let sub_fmt =
                    u16::from_le_bytes([d[content_start + 24], d[content_start + 25]]);
                let guid_tail = &d[content_start + 26..content_start + 40];
                const KS_TAIL: [u8; 14] = [
                    0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B,
                    0x71,
                ];
                if guid_tail == KS_TAIL {
                    audio_format = sub_fmt;
                }
            }
            fmt_data = Some((
                audio_format,
                channels,
                sample_rate,
                byte_rate,
                block_align,
                bits_per_sample,
            ));
        } else if &id == b"data" {
            data_size = Some(size as u64);
        }
        pos = content_end + (size % 2);
    }

    let (audio_format, channels, sample_rate, byte_rate, _block_align, bits_per_sample) =
        fmt_data.ok_or_else(|| corrupt("missing_required_box", "fmt chunk not found"))?;
    let data_size =
        data_size.ok_or_else(|| corrupt("missing_required_box", "data chunk not found"))?;

    let byte_rate_eff = if byte_rate > 0 {
        byte_rate
    } else {
        sample_rate * (channels as u32) * (bits_per_sample as u32) / 8
    };
    let duration = if byte_rate_eff > 0 {
        data_size as f64 / byte_rate_eff as f64
    } else {
        0.0
    };
    let codec_name = map_wav_codec(audio_format, bits_per_sample);
    let stream_bit_rate: i64 = if audio_format == 1 {
        (sample_rate as i64) * (bits_per_sample as i64) * (channels as i64)
    } else {
        (byte_rate_eff as i64) * 8
    };

    let mut s = Stream::default();
    s.index = 0;
    s.codec_type = "audio".to_string();
    s.codec_name = codec_name;
    s.sample_rate = Some(sample_rate);
    s.channels = Some(channels as u32);
    s.bit_rate = Some(stream_bit_rate);
    s.duration = Some(duration);

    let fi = FormatInfo {
        format_name: "wav".to_string(),
        duration: Some(duration),
        size: d.len() as u64,
        bit_rate: Some((byte_rate_eff as i64) * 8),
    };
    Ok((vec![s], fi))
}

// ===================== Detection =====================

pub fn detect_format(data: &[u8]) -> Option<&'static str> {
    if data.len() >= 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WAVE" {
        return Some("wav");
    }
    if data.len() >= 3 && &data[0..3] == b"ID3" {
        return Some("mp3");
    }
    if looks_like_mp4(data) {
        return Some("mp4");
    }
    if find_mp3_frame(data, 0).is_some() {
        return Some("mp3");
    }
    None
}

// ===================== CLI / driver =====================
}


// ===================== AAC decode implementation =====================

mod aac_impl {
    #![allow(dead_code, unused_imports)]
    use std::collections::HashMap;
    use std::fmt::Write as FmtWrite;
    use std::path::{Path, PathBuf};

pub struct PErr {
    pub code: String,
    pub category: String,
    pub message: String,
}

impl PErr {
    fn new(category: &str, code: &str, message: impl Into<String>) -> Self {
        PErr {
            code: code.to_string(),
            category: category.to_string(),
            message: message.into(),
        }
    }
}

pub type R<T> = Result<T, PErr>;

pub fn corrupt(code: &str, msg: &str) -> PErr {
    PErr::new("corrupt_file", code, msg)
}

pub fn unsupported(code: &str, msg: &str) -> PErr {
    PErr::new("unsupported_format", code, msg)
}

pub fn io_err(code: &str, msg: &str) -> PErr {
    PErr::new("io_error", code, msg)
}

fn err_json(e: &PErr) -> String {
    format!(
        "{{\"error\":{{\"code\":\"{}\",\"category\":\"{}\",\"message\":\"{}\"}}}}",
        json_escape(&e.code),
        json_escape(&e.category),
        json_escape(&e.message)
    )
}

// ===================== Escaping =====================

fn json_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

fn xml_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

fn csv_escape(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

// ===================== Binary read helpers =====================

fn ru16(d: &[u8], p: usize) -> R<u16> {
    if p + 2 > d.len() {
        return Err(corrupt("truncated", "unexpected end of file"));
    }
    Ok(u16::from_be_bytes([d[p], d[p + 1]]))
}
fn ru32(d: &[u8], p: usize) -> R<u32> {
    if p + 4 > d.len() {
        return Err(corrupt("truncated", "unexpected end of file"));
    }
    Ok(u32::from_be_bytes([d[p], d[p + 1], d[p + 2], d[p + 3]]))
}
fn ru64(d: &[u8], p: usize) -> R<u64> {
    if p + 8 > d.len() {
        return Err(corrupt("truncated", "unexpected end of file"));
    }
    let mut a = [0u8; 8];
    a.copy_from_slice(&d[p..p + 8]);
    Ok(u64::from_be_bytes(a))
}

// ===================== Box parsing =====================

#[derive(Clone, Copy)]
struct BoxFull {
    typ: [u8; 4],
    hdr_start: usize,
    body_start: usize,
    end: usize,
}

fn parse_boxes_full(d: &[u8], start: usize, end: usize) -> R<Vec<BoxFull>> {
    if end > d.len() || start > end {
        return Err(corrupt("truncated", "box range beyond eof"));
    }
    let mut out = Vec::new();
    let mut pos = start;
    while pos + 8 <= end {
        let size32 = ru32(d, pos)?;
        let typ = [d[pos + 4], d[pos + 5], d[pos + 6], d[pos + 7]];
        let (hdr, bs): (usize, u64) = if size32 == 1 {
            if pos + 16 > end {
                return Err(corrupt("truncated", "box64 header truncated"));
            }
            (16, ru64(d, pos + 8)?)
        } else if size32 == 0 {
            (8, (end - pos) as u64)
        } else {
            (8, size32 as u64)
        };
        if bs < hdr as u64 {
            return Err(corrupt("invalid_header", "invalid box size"));
        }
        let box_end = pos as u64 + bs;
        if box_end > end as u64 {
            return Err(corrupt("truncated", "box runs past end of range"));
        }
        let cs = pos + hdr;
        let ce = box_end as usize;
        out.push(BoxFull {
            typ,
            hdr_start: pos,
            body_start: cs,
            end: ce,
        });
        pos = ce;
    }
    Ok(out)
}

type BoxRec = ([u8; 4], usize, usize);

fn parse_boxes(d: &[u8], start: usize, end: usize) -> R<Vec<BoxRec>> {
    Ok(parse_boxes_full(d, start, end)?
        .into_iter()
        .map(|b| (b.typ, b.body_start, b.end))
        .collect())
}

fn find_box(boxes: &[BoxRec], name: &[u8; 4]) -> Option<(usize, usize)> {
    boxes.iter().find(|b| &b.0 == name).map(|b| (b.1, b.2))
}

#[allow(dead_code)]
fn find_all(boxes: &[BoxRec], name: &[u8; 4]) -> Vec<(usize, usize)> {
    boxes
        .iter()
        .filter(|b| &b.0 == name)
        .map(|b| (b.1, b.2))
        .collect()
}

fn find_child<'a>(children: &'a [BoxFull], name: &[u8; 4]) -> Option<&'a BoxFull> {
    children.iter().find(|b| &b.typ == name)
}

// ===================== Codec helpers (mirrors probe) =====================

fn parse_hdlr(d: &[u8], cs: usize, ce: usize) -> R<[u8; 4]> {
    if cs + 12 > ce {
        return Err(corrupt("truncated", "hdlr box truncated"));
    }
    Ok([d[cs + 8], d[cs + 9], d[cs + 10], d[cs + 11]])
}

fn fourcc_to_string(f: &[u8; 4]) -> String {
    let mut s = String::new();
    for &b in f.iter() {
        if b.is_ascii_graphic() || b == b' ' {
            s.push(b as char);
        } else {
            s.push('?');
        }
    }
    s
}

fn map_video_codec(fourcc: &str) -> String {
    match fourcc {
        "avc1" | "avc3" => "h264".to_string(),
        "hev1" | "hvc1" => "hevc".to_string(),
        "mp4v" => "mpeg4".to_string(),
        "vp09" => "vp9".to_string(),
        "av01" => "av1".to_string(),
        other => other.to_string(),
    }
}

fn map_audio_codec(fourcc: &str) -> String {
    match fourcc {
        "mp4a" => "aac".to_string(),
        "ac-3" => "ac3".to_string(),
        "ec-3" => "eac3".to_string(),
        "alac" => "alac".to_string(),
        "Opus" | "opus" => "opus".to_string(),
        "twos" | "sowt" => "pcm".to_string(),
        other => other.to_string(),
    }
}

fn find_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    let end = hay.len() - needle.len();
    for i in 0..=end {
        if &hay[i..i + needle.len()] == needle {
            return Some(i);
        }
    }
    None
}

fn looks_like_mp4(data: &[u8]) -> bool {
    let mut pos = 0usize;
    let mut count = 0;
    let known: &[&[u8]] = &[
        b"ftyp", b"moov", b"mdat", b"free", b"skip", b"wide", b"pnot", b"uuid", b"meta",
    ];
    while pos + 8 <= data.len() && count < 8 {
        let size32 = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]);
        let typ = &data[pos + 4..pos + 8];
        if known.contains(&typ) {
            return true;
        }
        let (hdr, bs): (u64, u64) = if size32 == 1 {
            if pos + 16 > data.len() {
                return false;
            }
            let mut a = [0u8; 8];
            a.copy_from_slice(&data[pos + 8..pos + 16]);
            (16, u64::from_be_bytes(a))
        } else if size32 == 0 {
            break;
        } else {
            (8, size32 as u64)
        };
        if bs < hdr {
            return false;
        }
        pos += bs as usize;
        count += 1;
    }
    false
}

// ===================== Shared decode types =====================

pub struct AudioTrackData {
    pub track_index: usize,
    pub audio_ordinal: usize,
    pub codec_name: String,
    pub object_type_indication: Option<u8>,
    pub mp4a_channels: u32,
    pub mp4a_sample_rate: u32,
    pub timescale: u32,
    pub asc: Vec<u8>,
    pub elst_media_time: i64,
    pub samples: Vec<Vec<u8>>,
}

pub struct DecodeInput {
    pub audio_tracks: Vec<AudioTrackData>,
    pub total_streams: usize,
}

// ===================== sample table readers =====================

fn read_stco(d: &[u8], cs: usize, ce: usize) -> R<Vec<u64>> {
    if cs + 8 > ce {
        return Err(corrupt("truncated", "stco truncated"));
    }
    let count = ru32(d, cs + 4)?;
    let mut pos = cs + 8;
    let mut v = Vec::with_capacity(count as usize);
    for _ in 0..count {
        if pos + 4 > ce {
            return Err(corrupt("truncated", "stco entries truncated"));
        }
        v.push(ru32(d, pos)? as u64);
        pos += 4;
    }
    Ok(v)
}

fn read_co64(d: &[u8], cs: usize, ce: usize) -> R<Vec<u64>> {
    if cs + 8 > ce {
        return Err(corrupt("truncated", "co64 truncated"));
    }
    let count = ru32(d, cs + 4)?;
    let mut pos = cs + 8;
    let mut v = Vec::with_capacity(count as usize);
    for _ in 0..count {
        if pos + 8 > ce {
            return Err(corrupt("truncated", "co64 entries truncated"));
        }
        v.push(ru64(d, pos)?);
        pos += 8;
    }
    Ok(v)
}

fn read_stsz_sizes(d: &[u8], cs: usize, ce: usize) -> R<Vec<u32>> {
    if cs + 12 > ce {
        return Err(corrupt("truncated", "stsz truncated"));
    }
    let sample_size = ru32(d, cs + 4)?;
    let sample_count = ru32(d, cs + 8)?;
    if sample_size != 0 {
        return Ok(vec![sample_size; sample_count as usize]);
    }
    let mut v = Vec::with_capacity(sample_count as usize);
    let mut pos = cs + 12;
    for _ in 0..sample_count {
        if pos + 4 > ce {
            return Err(corrupt("truncated", "stsz entries truncated"));
        }
        v.push(ru32(d, pos)?);
        pos += 4;
    }
    Ok(v)
}

fn read_stsc_entries(d: &[u8], cs: usize, ce: usize) -> R<Vec<(u32, u32, u32)>> {
    if cs + 8 > ce {
        return Err(corrupt("truncated", "stsc truncated"));
    }
    let count = ru32(d, cs + 4)?;
    let mut pos = cs + 8;
    let mut v = Vec::with_capacity(count as usize);
    for _ in 0..count {
        if pos + 12 > ce {
            return Err(corrupt("truncated", "stsc entries truncated"));
        }
        let fc = ru32(d, pos)?;
        let spc = ru32(d, pos + 4)?;
        let sdi = ru32(d, pos + 8)?;
        v.push((fc, spc, sdi));
        pos += 12;
    }
    Ok(v)
}

fn expand_stsc(entries: &[(u32, u32, u32)], num_chunks: u32) -> R<Vec<u32>> {
    if num_chunks == 0 {
        return Ok(Vec::new());
    }
    if entries.is_empty() {
        return Err(corrupt("missing_required_box", "stsc has no entries"));
    }
    let mut result = vec![0u32; num_chunks as usize];
    for (idx, &(first_chunk, spc, _sdi)) in entries.iter().enumerate() {
        if first_chunk == 0 || first_chunk > num_chunks {
            return Err(corrupt("invalid_header", "stsc first_chunk out of range"));
        }
        let end = if idx + 1 < entries.len() {
            let next = entries[idx + 1].0;
            if next <= first_chunk || next > num_chunks + 1 {
                return Err(corrupt("invalid_header", "stsc entries out of order"));
            }
            next - 1
        } else {
            num_chunks
        };
        for c in first_chunk..=end {
            result[(c - 1) as usize] = spc;
        }
    }
    Ok(result)
}

fn build_sample_ranges(
    sizes: &[u32],
    stsc_entries: &[(u32, u32, u32)],
    chunk_offsets: &[u64],
    total_len: u64,
) -> R<Vec<(u64, u32)>> {
    let num_chunks = chunk_offsets.len() as u32;
    if num_chunks == 0 {
        if !sizes.is_empty() {
            return Err(corrupt(
                "invalid_header",
                "samples present but no chunk offsets",
            ));
        }
        return Ok(Vec::new());
    }
    let per_chunk_counts = expand_stsc(stsc_entries, num_chunks)?;
    let mut out = Vec::with_capacity(sizes.len());
    let mut sample_idx = 0usize;
    for c in 0..num_chunks as usize {
        let cnt = per_chunk_counts[c] as usize;
        let mut offset = chunk_offsets[c];
        for _ in 0..cnt {
            if sample_idx >= sizes.len() {
                return Err(corrupt(
                    "truncated",
                    "sample count mismatch between stsz and stsc",
                ));
            }
            let sz = sizes[sample_idx];
            let end = offset
                .checked_add(sz as u64)
                .ok_or_else(|| corrupt("invalid_header", "sample offset overflow"))?;
            if end > total_len {
                return Err(corrupt("truncated", "sample data out of range"));
            }
            out.push((offset, sz));
            offset = end;
            sample_idx += 1;
        }
    }
    if sample_idx != sizes.len() {
        return Err(corrupt(
            "invalid_header",
            "sample count mismatch between stsz and stsc",
        ));
    }
    Ok(out)
}

fn read_time_fields(d: &[u8], body_start: usize) -> R<(u32, u64)> {
    if body_start >= d.len() {
        return Err(corrupt("truncated", "mvhd/mdhd box truncated"));
    }
    let version = d[body_start];
    if version == 1 {
        let timescale = ru32(d, body_start + 20)?;
        let duration = ru64(d, body_start + 24)?;
        Ok((timescale, duration))
    } else {
        let timescale = ru32(d, body_start + 12)?;
        let duration = ru32(d, body_start + 16)? as u64;
        Ok((timescale, duration))
    }
}

// ===================== esds / descriptor parsing =====================

fn read_desc_len(d: &[u8], pos: &mut usize, end: usize) -> Option<u32> {
    let mut len: u32 = 0;
    let mut count = 0;
    loop {
        if *pos >= end || count >= 4 {
            return None;
        }
        let b = d[*pos];
        *pos += 1;
        len = (len << 7) | (b & 0x7f) as u32;
        count += 1;
        if b & 0x80 == 0 {
            break;
        }
    }
    Some(len)
}

struct EsdsInfo {
    object_type_indication: Option<u8>,
    asc: Vec<u8>,
}

fn parse_esds(d: &[u8], cs: usize, ce: usize) -> EsdsInfo {
    let mut info = EsdsInfo {
        object_type_indication: None,
        asc: Vec::new(),
    };
    if cs + 4 > ce {
        return info;
    }
    let mut pos = cs + 4; // skip version/flags
    // Expect tag 0x03 (ES_Descriptor)
    if pos >= ce {
        return info;
    }
    let tag = d[pos];
    pos += 1;
    if tag != 0x03 {
        return info;
    }
    let len = match read_desc_len(d, &mut pos, ce) {
        Some(l) => l,
        None => return info,
    };
    let es_end = (pos as u64 + len as u64).min(ce as u64) as usize;
    // ES_ID u16, flags u8
    if pos + 3 > es_end {
        return info;
    }
    let flags = d[pos + 2];
    pos += 3;
    if flags & 0x80 != 0 {
        // streamDependenceFlag -> dependsOn_ES_ID u16
        pos += 2;
    }
    if flags & 0x40 != 0 {
        // URL_Flag -> URLlength u8 + URL
        if pos >= es_end {
            return info;
        }
        let url_len = d[pos] as usize;
        pos += 1 + url_len;
    }
    if flags & 0x20 != 0 {
        // OCRstreamFlag -> OCR_ES_Id u16
        pos += 2;
    }
    // now parse nested descriptors within [pos, es_end)
    while pos < es_end {
        if pos >= d.len() {
            break;
        }
        let dtag = d[pos];
        pos += 1;
        let dlen = match read_desc_len(d, &mut pos, es_end) {
            Some(l) => l,
            None => break,
        };
        let dend = (pos as u64 + dlen as u64).min(es_end as u64) as usize;
        if dtag == 0x04 {
            // DecoderConfigDescriptor
            if pos < dend && pos < d.len() {
                info.object_type_indication = Some(d[pos]);
            }
            // nested DecoderSpecificInfo (tag 0x05) inside this descriptor,
            // after 13 fixed bytes
            let inner_start = pos + 13;
            if inner_start <= dend {
                let mut ipos = inner_start;
                while ipos < dend {
                    if ipos >= d.len() {
                        break;
                    }
                    let itag = d[ipos];
                    ipos += 1;
                    let ilen = match read_desc_len(d, &mut ipos, dend) {
                        Some(l) => l,
                        None => break,
                    };
                    let iend = (ipos as u64 + ilen as u64).min(dend as u64) as usize;
                    if itag == 0x05 {
                        if ipos <= iend && iend <= d.len() {
                            info.asc = d[ipos..iend].to_vec();
                        }
                    }
                    ipos = iend;
                }
            }
        }
        pos = dend;
    }
    info
}

fn parse_stsd_first_entry(d: &[u8], cs: usize, ce: usize) -> R<(usize, usize, [u8; 4])> {
    if cs + 8 > ce {
        return Err(corrupt("truncated", "stsd truncated"));
    }
    let entry_count = ru32(d, cs + 4)?;
    if entry_count == 0 {
        return Err(corrupt("invalid_header", "stsd has no entries"));
    }
    let entries = parse_boxes_full(d, cs + 8, ce)?;
    let first = entries
        .get(0)
        .ok_or_else(|| corrupt("invalid_header", "stsd entry missing"))?;
    Ok((first.hdr_start, first.end, first.typ))
}

fn parse_elst_media_time(d: &[u8], cs: usize, ce: usize) -> R<i64> {
    if cs + 8 > ce {
        return Err(corrupt("truncated", "elst truncated"));
    }
    let version = d[cs];
    let count = ru32(d, cs + 4)?;
    let mut pos = cs + 8;
    for _ in 0..count {
        let media_time: i64 = if version == 1 {
            if pos + 20 > ce {
                return Err(corrupt("truncated", "elst entry truncated"));
            }
            let mt = ru64(d, pos + 8)? as i64;
            pos += 20;
            mt
        } else {
            if pos + 12 > ce {
                return Err(corrupt("truncated", "elst entry truncated"));
            }
            let mt = ru32(d, pos + 4)? as i32 as i64;
            pos += 12;
            mt
        };
        if media_time >= 0 {
            return Ok(media_time);
        }
    }
    Ok(-1)
}

// ===================== parse_input (decode) =====================

pub fn parse_input(d: &[u8]) -> R<DecodeInput> {
    if !looks_like_mp4(d) {
        return Err(unsupported(
            "unsupported_format",
            "input is not a recognized MP4 file",
        ));
    }
    let top = parse_boxes_full(d, 0, d.len())?;
    let moov = find_child(&top, b"moov").ok_or_else(|| {
        unsupported("unsupported_format", "moov box not found")
    })?;
    let moov_children = parse_boxes_full(d, moov.body_start, moov.end)?;

    let mvhd = find_child(&moov_children, b"mvhd")
        .ok_or_else(|| corrupt("missing_required_box", "mvhd box not found"))?;
    let (_mvhd_timescale, _mvhd_duration) = read_time_fields(d, mvhd.body_start)?;

    let mut audio_tracks: Vec<AudioTrackData> = Vec::new();
    let mut total_streams = 0usize;

    let traks: Vec<&BoxFull> = moov_children.iter().filter(|b| &b.typ == b"trak").collect();

    for (track_index, trak) in traks.iter().enumerate() {
        total_streams += 1;
        let trak_children = parse_boxes_full(d, trak.body_start, trak.end)?;
        let mdia = match find_child(&trak_children, b"mdia") {
            Some(m) => m,
            None => continue,
        };
        let mdia_children = parse_boxes_full(d, mdia.body_start, mdia.end)?;
        let hdlr = match find_child(&mdia_children, b"hdlr") {
            Some(h) => h,
            None => continue,
        };
        let handler = parse_hdlr(d, hdlr.body_start, hdlr.end)?;
        if &handler != b"soun" {
            continue;
        }

        let mdhd = find_child(&mdia_children, b"mdhd")
            .ok_or_else(|| corrupt("missing_required_box", "mdhd box not found"))?;
        let (mdhd_timescale, _mdhd_duration) = read_time_fields(d, mdhd.body_start)?;

        let minf = find_child(&mdia_children, b"minf")
            .ok_or_else(|| corrupt("missing_required_box", "minf box not found"))?;
        let minf_children = parse_boxes_full(d, minf.body_start, minf.end)?;
        let stbl = find_child(&minf_children, b"stbl")
            .ok_or_else(|| corrupt("missing_required_box", "stbl box not found"))?;
        let stbl_children = parse_boxes_full(d, stbl.body_start, stbl.end)?;

        let stsd = find_child(&stbl_children, b"stsd")
            .ok_or_else(|| corrupt("missing_required_box", "stsd box not found"))?;
        let (es, ee, fourcc) = parse_stsd_first_entry(d, stsd.body_start, stsd.end)?;
        let fourcc_str = fourcc_to_string(&fourcc);
        let codec_name = map_audio_codec(&fourcc_str);

        let mut mp4a_channels: u32 = 0;
        let mut mp4a_sample_rate: u32 = 0;
        let mut object_type_indication: Option<u8> = None;
        let mut asc: Vec<u8> = Vec::new();

        if fourcc_str == "mp4a" {
            if let Ok(ch) = ru16(d, es + 24) {
                mp4a_channels = ch as u32;
            }
            if let Ok(sr) = ru32(d, es + 32) {
                mp4a_sample_rate = sr >> 16;
            }
            let child_start = es + 36;
            if child_start <= ee {
                if let Ok(entry_children) = parse_boxes_full(d, child_start, ee) {
                    if let Some(esds) = find_child(&entry_children, b"esds") {
                        let info = parse_esds(d, esds.body_start, esds.end);
                        object_type_indication = info.object_type_indication;
                        asc = info.asc;
                    }
                }
            }
        }

        let mut elst_media_time: i64 = -1;
        if let Some(edts) = find_child(&trak_children, b"edts") {
            if let Ok(edts_children) = parse_boxes_full(d, edts.body_start, edts.end) {
                if let Some(elst) = find_child(&edts_children, b"elst") {
                    elst_media_time = parse_elst_media_time(d, elst.body_start, elst.end)?;
                }
            }
        }

        let stsz = find_child(&stbl_children, b"stsz")
            .ok_or_else(|| corrupt("missing_required_box", "stsz box not found"))?;
        let stsc = find_child(&stbl_children, b"stsc")
            .ok_or_else(|| corrupt("missing_required_box", "stsc box not found"))?;
        let stco_opt = find_child(&stbl_children, b"stco");
        let co64_opt = find_child(&stbl_children, b"co64");

        let offsets: Vec<u64> = if let Some(s) = stco_opt {
            read_stco(d, s.body_start, s.end)?
        } else if let Some(c) = co64_opt {
            read_co64(d, c.body_start, c.end)?
        } else {
            return Err(corrupt("missing_required_box", "stco/co64 box not found"));
        };

        let sizes = read_stsz_sizes(d, stsz.body_start, stsz.end)?;
        let stsc_entries = read_stsc_entries(d, stsc.body_start, stsc.end)?;
        let ranges = build_sample_ranges(&sizes, &stsc_entries, &offsets, d.len() as u64)?;

        let mut samples: Vec<Vec<u8>> = Vec::with_capacity(ranges.len());
        for (off, sz) in ranges {
            let start = off as usize;
            let end = start + sz as usize;
            if end > d.len() {
                return Err(corrupt("truncated", "sample data out of range"));
            }
            samples.push(d[start..end].to_vec());
        }

        let audio_ordinal = audio_tracks.len() + 1;
        audio_tracks.push(AudioTrackData {
            track_index,
            audio_ordinal,
            codec_name,
            object_type_indication,
            mp4a_channels,
            mp4a_sample_rate,
            timescale: mdhd_timescale,
            asc,
            elst_media_time,
            samples,
        });
    }

    Ok(DecodeInput {
        audio_tracks,
        total_streams,
    })
}


// ---------------------------------------------------------------------------
// AAC constant tables (ISO/IEC 14496-3 normative data).
// Huffman codebooks, scalefactor band offsets and TNS coefficient maps,
// transcribed from the published standard tables (as printed in the
// FFmpeg aactab.c / FAAD2 sources) and verified programmatically:
// every Huffman table is a complete prefix code (Kraft sum == 1).
// ---------------------------------------------------------------------------

pub const SF_HUFF: [(u32, u8); 121] = [
    (262120, 18), (262118, 18), (262119, 18), (262117, 18), (524277, 19), (524273, 19),
    (524269, 19), (524278, 19), (524270, 19), (524271, 19), (524272, 19), (524284, 19),
    (524285, 19), (524287, 19), (524286, 19), (524279, 19), (524280, 19), (524283, 19),
    (524281, 19), (262116, 18), (524282, 19), (262115, 18), (131055, 17), (131056, 17),
    (65525, 16), (131054, 17), (65522, 16), (65523, 16), (65524, 16), (65521, 16),
    (32758, 15), (32759, 15), (16377, 14), (16373, 14), (16375, 14), (16371, 14),
    (16374, 14), (16370, 14), (8183, 13), (8181, 13), (4089, 12), (4087, 12),
    (4086, 12), (2041, 11), (4084, 12), (2040, 11), (1017, 10), (1015, 10),
    (1013, 10), (504, 9), (503, 9), (250, 8), (248, 8), (246, 8),
    (121, 7), (58, 6), (56, 6), (26, 5), (11, 4), (4, 3),
    (0, 1), (10, 4), (12, 4), (27, 5), (57, 6), (59, 6),
    (120, 7), (122, 7), (247, 8), (249, 8), (502, 9), (505, 9),
    (1012, 10), (1014, 10), (1016, 10), (2037, 11), (2036, 11), (2038, 11),
    (2039, 11), (4085, 12), (4088, 12), (8180, 13), (8182, 13), (8184, 13),
    (16376, 14), (16372, 14), (65520, 16), (32756, 15), (65526, 16), (32757, 15),
    (262114, 18), (524249, 19), (524250, 19), (524251, 19), (524252, 19), (524253, 19),
    (524254, 19), (524248, 19), (524242, 19), (524243, 19), (524244, 19), (524245, 19),
    (524246, 19), (524274, 19), (524255, 19), (524263, 19), (524264, 19), (524265, 19),
    (524266, 19), (524267, 19), (524262, 19), (524256, 19), (524257, 19), (524258, 19),
    (524259, 19), (524260, 19), (524261, 19), (524247, 19), (524268, 19), (524276, 19),
    (524275, 19),
];

pub const CB1_HUFF: [(u32, u8); 81] = [
    (2040, 11), (497, 9), (2045, 11), (1013, 10), (104, 7), (1008, 10),
    (2039, 11), (492, 9), (2037, 11), (1009, 10), (114, 7), (1012, 10),
    (116, 7), (17, 5), (118, 7), (491, 9), (108, 7), (1014, 10),
    (2044, 11), (481, 9), (2033, 11), (496, 9), (97, 7), (502, 9),
    (2034, 11), (490, 9), (2043, 11), (498, 9), (105, 7), (493, 9),
    (119, 7), (23, 5), (111, 7), (486, 9), (100, 7), (485, 9),
    (103, 7), (21, 5), (98, 7), (18, 5), (0, 1), (20, 5),
    (101, 7), (22, 5), (109, 7), (489, 9), (99, 7), (484, 9),
    (107, 7), (19, 5), (113, 7), (483, 9), (112, 7), (499, 9),
    (2046, 11), (487, 9), (2035, 11), (495, 9), (96, 7), (494, 9),
    (2032, 11), (482, 9), (2042, 11), (1011, 10), (106, 7), (488, 9),
    (117, 7), (16, 5), (115, 7), (500, 9), (110, 7), (1015, 10),
    (2038, 11), (480, 9), (2041, 11), (1010, 10), (102, 7), (501, 9),
    (2047, 11), (503, 9), (2036, 11),
];

pub const CB2_HUFF: [(u32, u8); 81] = [
    (499, 9), (111, 7), (509, 9), (235, 8), (35, 6), (234, 8),
    (503, 9), (232, 8), (506, 9), (242, 8), (45, 6), (112, 7),
    (32, 6), (6, 5), (43, 6), (110, 7), (40, 6), (233, 8),
    (505, 9), (102, 7), (248, 8), (231, 8), (27, 6), (241, 8),
    (500, 9), (107, 7), (501, 9), (236, 8), (42, 6), (108, 7),
    (44, 6), (10, 5), (39, 6), (103, 7), (26, 6), (245, 8),
    (36, 6), (8, 5), (31, 6), (9, 5), (0, 3), (7, 5),
    (29, 6), (11, 5), (48, 6), (239, 8), (28, 6), (100, 7),
    (30, 6), (12, 5), (41, 6), (243, 8), (47, 6), (240, 8),
    (508, 9), (113, 7), (498, 9), (244, 8), (33, 6), (230, 8),
    (247, 8), (104, 7), (504, 9), (238, 8), (34, 6), (101, 7),
    (49, 6), (2, 4), (38, 6), (237, 8), (37, 6), (106, 7),
    (507, 9), (114, 7), (510, 9), (105, 7), (46, 6), (246, 8),
    (511, 9), (109, 7), (502, 9),
];

pub const CB3_HUFF: [(u32, u8); 81] = [
    (0, 1), (9, 4), (239, 8), (11, 4), (25, 5), (240, 8),
    (491, 9), (486, 9), (1010, 10), (10, 4), (53, 6), (495, 9),
    (52, 6), (55, 6), (489, 9), (493, 9), (487, 9), (1011, 10),
    (494, 9), (1005, 10), (8186, 13), (492, 9), (498, 9), (2041, 11),
    (2040, 11), (1016, 10), (4088, 12), (8, 4), (56, 6), (1014, 10),
    (54, 6), (117, 7), (1009, 10), (1003, 10), (1004, 10), (4084, 12),
    (24, 5), (118, 7), (2036, 11), (57, 6), (116, 7), (1007, 10),
    (499, 9), (500, 9), (2038, 11), (488, 9), (1002, 10), (8188, 13),
    (242, 8), (497, 9), (4091, 12), (1013, 10), (2035, 11), (4092, 12),
    (238, 8), (1015, 10), (32766, 15), (496, 9), (2037, 11), (32765, 15),
    (8187, 13), (16378, 14), (65535, 16), (241, 8), (1008, 10), (16380, 14),
    (490, 9), (1006, 10), (16379, 14), (4086, 12), (4090, 12), (32764, 15),
    (2034, 11), (4085, 12), (65534, 16), (1012, 10), (2039, 11), (32763, 15),
    (4087, 12), (4089, 12), (32762, 15),
];

pub const CB4_HUFF: [(u32, u8); 81] = [
    (7, 4), (22, 5), (246, 8), (24, 5), (8, 4), (239, 8),
    (495, 9), (243, 8), (2040, 11), (25, 5), (23, 5), (237, 8),
    (21, 5), (1, 4), (226, 8), (240, 8), (112, 7), (1008, 10),
    (494, 9), (241, 8), (2042, 11), (238, 8), (228, 8), (1010, 10),
    (2038, 11), (1007, 10), (2045, 11), (5, 4), (20, 5), (242, 8),
    (9, 4), (4, 4), (229, 8), (244, 8), (232, 8), (1012, 10),
    (6, 4), (2, 4), (231, 8), (3, 4), (0, 4), (107, 7),
    (227, 8), (105, 7), (499, 9), (235, 8), (230, 8), (1014, 10),
    (110, 7), (106, 7), (500, 9), (1004, 10), (496, 9), (1017, 10),
    (245, 8), (236, 8), (2043, 11), (234, 8), (111, 7), (1015, 10),
    (2041, 11), (1011, 10), (4095, 12), (233, 8), (109, 7), (1016, 10),
    (108, 7), (104, 7), (501, 9), (1006, 10), (498, 9), (2036, 11),
    (2039, 11), (1009, 10), (4094, 12), (1005, 10), (497, 9), (2037, 11),
    (2046, 11), (1013, 10), (2044, 11),
];

pub const CB5_HUFF: [(u32, u8); 81] = [
    (8191, 13), (4087, 12), (2036, 11), (2024, 11), (1009, 10), (2030, 11),
    (2041, 11), (4088, 12), (8189, 13), (4093, 12), (2033, 11), (1000, 10),
    (488, 9), (240, 8), (492, 9), (1006, 10), (2034, 11), (4090, 12),
    (4084, 12), (1007, 10), (498, 9), (232, 8), (112, 7), (236, 8),
    (496, 9), (1002, 10), (2035, 11), (2027, 11), (491, 9), (234, 8),
    (26, 5), (8, 4), (25, 5), (238, 8), (495, 9), (2029, 11),
    (1008, 10), (242, 8), (115, 7), (11, 4), (0, 1), (10, 4),
    (113, 7), (243, 8), (2025, 11), (2031, 11), (494, 9), (239, 8),
    (24, 5), (9, 4), (27, 5), (235, 8), (489, 9), (2028, 11),
    (2038, 11), (1003, 10), (499, 9), (237, 8), (114, 7), (233, 8),
    (497, 9), (1005, 10), (2039, 11), (4086, 12), (2032, 11), (1001, 10),
    (493, 9), (241, 8), (490, 9), (1004, 10), (2040, 11), (4089, 12),
    (8188, 13), (4092, 12), (4085, 12), (2026, 11), (1011, 10), (1010, 10),
    (2037, 11), (4091, 12), (8190, 13),
];

pub const CB6_HUFF: [(u32, u8); 81] = [
    (2046, 11), (1021, 10), (497, 9), (491, 9), (500, 9), (490, 9),
    (496, 9), (1020, 10), (2045, 11), (1014, 10), (485, 9), (234, 8),
    (108, 7), (113, 7), (104, 7), (240, 8), (486, 9), (1015, 10),
    (499, 9), (239, 8), (50, 6), (39, 6), (40, 6), (38, 6),
    (49, 6), (235, 8), (503, 9), (488, 9), (111, 7), (46, 6),
    (8, 4), (4, 4), (6, 4), (41, 6), (107, 7), (494, 9),
    (495, 9), (114, 7), (45, 6), (2, 4), (0, 4), (3, 4),
    (47, 6), (115, 7), (506, 9), (487, 9), (110, 7), (43, 6),
    (7, 4), (1, 4), (5, 4), (44, 6), (109, 7), (492, 9),
    (505, 9), (238, 8), (48, 6), (36, 6), (42, 6), (37, 6),
    (51, 6), (236, 8), (498, 9), (1016, 10), (484, 9), (237, 8),
    (106, 7), (112, 7), (105, 7), (116, 7), (241, 8), (1018, 10),
    (2047, 11), (1017, 10), (502, 9), (493, 9), (504, 9), (489, 9),
    (501, 9), (1019, 10), (2044, 11),
];

pub const CB7_HUFF: [(u32, u8); 64] = [
    (0, 1), (5, 3), (55, 6), (116, 7), (242, 8), (491, 9),
    (1005, 10), (2039, 11), (4, 3), (12, 4), (53, 6), (113, 7),
    (236, 8), (238, 8), (494, 9), (501, 9), (54, 6), (52, 6),
    (114, 7), (234, 8), (241, 8), (489, 9), (499, 9), (1013, 10),
    (115, 7), (112, 7), (235, 8), (240, 8), (497, 9), (496, 9),
    (1004, 10), (1018, 10), (243, 8), (237, 8), (488, 9), (495, 9),
    (1007, 10), (1009, 10), (1017, 10), (2043, 11), (493, 9), (239, 8),
    (490, 9), (498, 9), (1011, 10), (1016, 10), (2041, 11), (2044, 11),
    (1006, 10), (492, 9), (500, 9), (1012, 10), (1015, 10), (2040, 11),
    (4093, 12), (4094, 12), (2038, 11), (1008, 10), (1010, 10), (1014, 10),
    (2042, 11), (2045, 11), (4092, 12), (4095, 12),
];

pub const CB8_HUFF: [(u32, u8); 64] = [
    (14, 5), (5, 4), (16, 5), (48, 6), (111, 7), (241, 8),
    (506, 9), (1022, 10), (3, 4), (0, 3), (4, 4), (18, 5),
    (44, 6), (106, 7), (117, 7), (248, 8), (15, 5), (2, 4),
    (6, 4), (20, 5), (46, 6), (105, 7), (114, 7), (245, 8),
    (47, 6), (17, 5), (19, 5), (42, 6), (50, 6), (108, 7),
    (236, 8), (250, 8), (113, 7), (43, 6), (45, 6), (49, 6),
    (109, 7), (112, 7), (242, 8), (505, 9), (239, 8), (104, 7),
    (51, 6), (107, 7), (110, 7), (238, 8), (249, 8), (1020, 10),
    (504, 9), (116, 7), (115, 7), (237, 8), (240, 8), (246, 8),
    (502, 9), (509, 9), (1021, 10), (243, 8), (244, 8), (247, 8),
    (503, 9), (507, 9), (508, 9), (1023, 10),
];

pub const CB9_HUFF: [(u32, u8); 169] = [
    (0, 1), (5, 3), (55, 6), (231, 8), (478, 9), (974, 10),
    (985, 10), (1992, 11), (1997, 11), (4040, 12), (4061, 12), (8164, 13),
    (8172, 13), (4, 3), (12, 4), (53, 6), (114, 7), (234, 8),
    (237, 8), (482, 9), (977, 10), (979, 10), (992, 10), (2008, 11),
    (4047, 12), (4053, 12), (54, 6), (52, 6), (113, 7), (232, 8),
    (236, 8), (481, 9), (975, 10), (989, 10), (987, 10), (2000, 11),
    (4039, 12), (4052, 12), (4068, 12), (230, 8), (112, 7), (233, 8),
    (477, 9), (483, 9), (978, 10), (988, 10), (1996, 11), (1994, 11),
    (2014, 11), (4056, 12), (4074, 12), (8155, 13), (479, 9), (235, 8),
    (476, 9), (486, 9), (981, 10), (990, 10), (1995, 11), (2013, 11),
    (2012, 11), (4045, 12), (4066, 12), (4071, 12), (8161, 13), (976, 10),
    (480, 9), (484, 9), (982, 10), (1989, 11), (2001, 11), (2011, 11),
    (4050, 12), (2016, 11), (4057, 12), (4075, 12), (8163, 13), (8169, 13),
    (1988, 11), (485, 9), (983, 10), (1990, 11), (1999, 11), (2010, 11),
    (4043, 12), (4058, 12), (4067, 12), (4073, 12), (8166, 13), (8179, 13),
    (8183, 13), (2003, 11), (984, 10), (993, 10), (2004, 11), (2009, 11),
    (4051, 12), (4062, 12), (8157, 13), (8153, 13), (8162, 13), (8170, 13),
    (8177, 13), (8182, 13), (2002, 11), (980, 10), (986, 10), (1991, 11),
    (2007, 11), (2018, 11), (4046, 12), (4059, 12), (8152, 13), (8174, 13),
    (16368, 14), (8180, 13), (16370, 14), (2017, 11), (991, 10), (1993, 11),
    (2006, 11), (4042, 12), (4048, 12), (4069, 12), (4070, 12), (8171, 13),
    (8175, 13), (16371, 14), (16372, 14), (16373, 14), (4064, 12), (1998, 11),
    (2005, 11), (4038, 12), (4049, 12), (4065, 12), (8160, 13), (8168, 13),
    (8176, 13), (16369, 14), (16376, 14), (16374, 14), (32764, 15), (4072, 12),
    (2015, 11), (4041, 12), (4055, 12), (4060, 12), (8156, 13), (8159, 13),
    (8173, 13), (8181, 13), (16377, 14), (16379, 14), (32765, 15), (32766, 15),
    (8167, 13), (4044, 12), (4054, 12), (4063, 12), (8158, 13), (8154, 13),
    (8165, 13), (8178, 13), (16378, 14), (16375, 14), (16380, 14), (16381, 14),
    (32767, 15),
];

pub const CB10_HUFF: [(u32, u8); 169] = [
    (34, 6), (8, 5), (29, 6), (38, 6), (95, 7), (211, 8),
    (463, 9), (976, 10), (983, 10), (1005, 10), (2032, 11), (2038, 11),
    (4093, 12), (7, 5), (0, 4), (1, 4), (9, 5), (32, 6),
    (84, 7), (96, 7), (213, 8), (220, 8), (468, 9), (973, 10),
    (990, 10), (2023, 11), (28, 6), (2, 4), (6, 5), (12, 5),
    (30, 6), (40, 6), (91, 7), (205, 8), (217, 8), (462, 9),
    (476, 9), (985, 10), (1009, 10), (37, 6), (11, 5), (10, 5),
    (13, 5), (36, 6), (87, 7), (97, 7), (204, 8), (221, 8),
    (460, 9), (478, 9), (979, 10), (999, 10), (93, 7), (33, 6),
    (31, 6), (35, 6), (39, 6), (89, 7), (100, 7), (216, 8),
    (223, 8), (466, 9), (482, 9), (989, 10), (1006, 10), (209, 8),
    (85, 7), (41, 6), (86, 7), (88, 7), (98, 7), (206, 8),
    (224, 8), (226, 8), (474, 9), (980, 10), (995, 10), (2027, 11),
    (457, 9), (94, 7), (90, 7), (92, 7), (99, 7), (202, 8),
    (218, 8), (455, 9), (458, 9), (480, 9), (987, 10), (1000, 10),
    (2028, 11), (483, 9), (210, 8), (203, 8), (208, 8), (215, 8),
    (219, 8), (454, 9), (469, 9), (472, 9), (970, 10), (986, 10),
    (2026, 11), (2033, 11), (481, 9), (212, 8), (207, 8), (214, 8),
    (222, 8), (225, 8), (464, 9), (470, 9), (977, 10), (981, 10),
    (1010, 10), (2030, 11), (2043, 11), (1001, 10), (461, 9), (456, 9),
    (459, 9), (465, 9), (471, 9), (479, 9), (975, 10), (992, 10),
    (1007, 10), (2022, 11), (2040, 11), (4090, 12), (1003, 10), (477, 9),
    (467, 9), (473, 9), (475, 9), (978, 10), (972, 10), (988, 10),
    (1002, 10), (2029, 11), (2035, 11), (2041, 11), (4089, 12), (2034, 11),
    (974, 10), (484, 9), (971, 10), (984, 10), (982, 10), (994, 10),
    (997, 10), (2024, 11), (2036, 11), (2037, 11), (2039, 11), (4091, 12),
    (2042, 11), (1004, 10), (991, 10), (993, 10), (996, 10), (998, 10),
    (1008, 10), (2025, 11), (2031, 11), (4088, 12), (4094, 12), (4092, 12),
    (4095, 12),
];

pub const CB11_HUFF: [(u32, u8); 289] = [
    (0, 4), (6, 5), (25, 6), (61, 7), (156, 8), (198, 8),
    (423, 9), (912, 10), (962, 10), (991, 10), (2022, 11), (2035, 11),
    (4091, 12), (2028, 11), (4090, 12), (4094, 12), (910, 10), (5, 5),
    (1, 4), (8, 5), (20, 6), (55, 7), (66, 7), (146, 8),
    (175, 8), (401, 9), (421, 9), (437, 9), (926, 10), (960, 10),
    (930, 10), (973, 10), (2006, 11), (174, 8), (23, 6), (7, 5),
    (9, 5), (24, 6), (57, 7), (64, 7), (142, 8), (163, 8),
    (184, 8), (409, 9), (428, 9), (449, 9), (945, 10), (918, 10),
    (958, 10), (970, 10), (157, 8), (60, 7), (21, 6), (22, 6),
    (26, 6), (59, 7), (68, 7), (145, 8), (165, 8), (190, 8),
    (406, 9), (430, 9), (441, 9), (929, 10), (913, 10), (933, 10),
    (981, 10), (148, 8), (154, 8), (54, 7), (56, 7), (58, 7),
    (65, 7), (140, 8), (155, 8), (176, 8), (195, 8), (414, 9),
    (427, 9), (444, 9), (927, 10), (911, 10), (937, 10), (975, 10),
    (147, 8), (191, 8), (62, 7), (63, 7), (67, 7), (69, 7),
    (158, 8), (167, 8), (185, 8), (404, 9), (418, 9), (442, 9),
    (451, 9), (934, 10), (935, 10), (955, 10), (980, 10), (159, 8),
    (416, 9), (143, 8), (141, 8), (144, 8), (152, 8), (166, 8),
    (182, 8), (196, 8), (415, 9), (431, 9), (447, 9), (921, 10),
    (959, 10), (948, 10), (969, 10), (999, 10), (168, 8), (438, 9),
    (171, 8), (164, 8), (170, 8), (178, 8), (194, 8), (197, 8),
    (408, 9), (420, 9), (440, 9), (908, 10), (932, 10), (964, 10),
    (966, 10), (989, 10), (1000, 10), (173, 8), (943, 10), (402, 9),
    (189, 8), (188, 8), (398, 9), (407, 9), (410, 9), (419, 9),
    (433, 9), (909, 10), (920, 10), (951, 10), (979, 10), (977, 10),
    (987, 10), (2013, 11), (180, 8), (990, 10), (425, 9), (411, 9),
    (412, 9), (417, 9), (426, 9), (429, 9), (435, 9), (907, 10),
    (946, 10), (952, 10), (974, 10), (993, 10), (992, 10), (2002, 11),
    (2021, 11), (183, 8), (2019, 11), (443, 9), (424, 9), (422, 9),
    (432, 9), (434, 9), (439, 9), (923, 10), (922, 10), (954, 10),
    (949, 10), (982, 10), (2007, 11), (996, 10), (2008, 11), (2026, 11),
    (186, 8), (2024, 11), (928, 10), (445, 9), (436, 9), (906, 10),
    (452, 9), (914, 10), (938, 10), (944, 10), (956, 10), (983, 10),
    (2004, 11), (2012, 11), (2011, 11), (2005, 11), (2032, 11), (193, 8),
    (2043, 11), (968, 10), (931, 10), (917, 10), (925, 10), (940, 10),
    (942, 10), (965, 10), (984, 10), (994, 10), (998, 10), (2020, 11),
    (2023, 11), (2016, 11), (2025, 11), (2039, 11), (400, 9), (2034, 11),
    (915, 10), (446, 9), (448, 9), (916, 10), (919, 10), (941, 10),
    (963, 10), (961, 10), (978, 10), (2010, 11), (2009, 11), (2015, 11),
    (2027, 11), (2036, 11), (2042, 11), (405, 9), (2040, 11), (957, 10),
    (924, 10), (939, 10), (936, 10), (947, 10), (953, 10), (976, 10),
    (995, 10), (997, 10), (2018, 11), (2014, 11), (2029, 11), (2033, 11),
    (2041, 11), (2044, 11), (403, 9), (4093, 12), (988, 10), (950, 10),
    (967, 10), (972, 10), (971, 10), (985, 10), (986, 10), (2003, 11),
    (2017, 11), (2030, 11), (2031, 11), (2037, 11), (2038, 11), (4092, 12),
    (4095, 12), (413, 9), (450, 9), (181, 8), (161, 8), (150, 8),
    (151, 8), (149, 8), (153, 8), (160, 8), (162, 8), (172, 8),
    (169, 8), (177, 8), (179, 8), (187, 8), (192, 8), (399, 9),
    (4, 5),
];

pub struct SpectralBook {
    pub table: &'static [(u32, u8)],
    pub dim: usize,
    pub base: u32,
    pub signed: bool,
    pub escape: bool,
}

pub fn spectral_book(cb: usize) -> Option<SpectralBook> {
    let (table, dim, base, signed, escape): (&'static [(u32, u8)], usize, u32, bool, bool) = match cb {
        1 => (&CB1_HUFF, 4, 3, true, false),
        2 => (&CB2_HUFF, 4, 3, true, false),
        3 => (&CB3_HUFF, 4, 3, false, false),
        4 => (&CB4_HUFF, 4, 3, false, false),
        5 => (&CB5_HUFF, 2, 9, true, false),
        6 => (&CB6_HUFF, 2, 9, true, false),
        7 => (&CB7_HUFF, 2, 8, false, false),
        8 => (&CB8_HUFF, 2, 8, false, false),
        9 => (&CB9_HUFF, 2, 13, false, false),
        10 => (&CB10_HUFF, 2, 13, false, false),
        11 => (&CB11_HUFF, 2, 17, false, true),
        _ => return None,
    };
    Some(SpectralBook { table, dim, base, signed, escape })
}

const SWB_LONG_96: [u16; 42] = [
    0, 4, 8, 12, 16, 20, 24, 28,
    32, 36, 40, 44, 48, 52, 56, 64,
    72, 80, 88, 96, 108, 120, 132, 144,
    156, 172, 188, 212, 240, 276, 320, 384,
    448, 512, 576, 640, 704, 768, 832, 896,
    960, 1024,
];
const SWB_LONG_64: [u16; 48] = [
    0, 4, 8, 12, 16, 20, 24, 28,
    32, 36, 40, 44, 48, 52, 56, 64,
    72, 80, 88, 100, 112, 124, 140, 156,
    172, 192, 216, 240, 268, 304, 344, 384,
    424, 464, 504, 544, 584, 624, 664, 704,
    744, 784, 824, 864, 904, 944, 984, 1024,
];
const SWB_LONG_48: [u16; 50] = [
    0, 4, 8, 12, 16, 20, 24, 28,
    32, 36, 40, 48, 56, 64, 72, 80,
    88, 96, 108, 120, 132, 144, 160, 176,
    196, 216, 240, 264, 292, 320, 352, 384,
    416, 448, 480, 512, 544, 576, 608, 640,
    672, 704, 736, 768, 800, 832, 864, 896,
    928, 1024,
];
const SWB_LONG_32: [u16; 52] = [
    0, 4, 8, 12, 16, 20, 24, 28,
    32, 36, 40, 48, 56, 64, 72, 80,
    88, 96, 108, 120, 132, 144, 160, 176,
    196, 216, 240, 264, 292, 320, 352, 384,
    416, 448, 480, 512, 544, 576, 608, 640,
    672, 704, 736, 768, 800, 832, 864, 896,
    928, 960, 992, 1024,
];
const SWB_LONG_24: [u16; 48] = [
    0, 4, 8, 12, 16, 20, 24, 28,
    32, 36, 40, 44, 52, 60, 68, 76,
    84, 92, 100, 108, 116, 124, 136, 148,
    160, 172, 188, 204, 220, 240, 260, 284,
    308, 336, 364, 396, 432, 468, 508, 552,
    600, 652, 704, 768, 832, 896, 960, 1024,
];
const SWB_LONG_16: [u16; 44] = [
    0, 8, 16, 24, 32, 40, 48, 56,
    64, 72, 80, 88, 100, 112, 124, 136,
    148, 160, 172, 184, 196, 212, 228, 244,
    260, 280, 300, 320, 344, 368, 396, 424,
    456, 492, 532, 572, 616, 664, 716, 772,
    832, 896, 960, 1024,
];
const SWB_LONG_8: [u16; 41] = [
    0, 12, 24, 36, 48, 60, 72, 84,
    96, 108, 120, 132, 144, 156, 172, 188,
    204, 220, 236, 252, 268, 288, 308, 328,
    348, 372, 396, 420, 448, 476, 508, 544,
    580, 620, 664, 712, 764, 820, 880, 944,
    1024,
];
const SWB_SHORT_96: [u16; 13] = [
    0, 4, 8, 12, 16, 20, 24, 32,
    40, 48, 64, 92, 128,
];
const SWB_SHORT_48: [u16; 15] = [
    0, 4, 8, 12, 16, 20, 28, 36,
    44, 56, 68, 80, 96, 112, 128,
];
const SWB_SHORT_24: [u16; 16] = [
    0, 4, 8, 12, 16, 20, 24, 28,
    36, 44, 52, 64, 76, 92, 108, 128,
];
const SWB_SHORT_16: [u16; 16] = [
    0, 4, 8, 12, 16, 20, 24, 28,
    32, 40, 48, 60, 72, 88, 108, 128,
];
const SWB_SHORT_8: [u16; 16] = [
    0, 4, 8, 12, 16, 20, 24, 28,
    36, 44, 52, 60, 72, 88, 108, 128,
];
pub fn swb_long(sf_index: usize) -> Option<&'static [u16]> {
    match sf_index {
        0 => Some(&SWB_LONG_96),
        1 => Some(&SWB_LONG_96),
        2 => Some(&SWB_LONG_64),
        3 => Some(&SWB_LONG_48),
        4 => Some(&SWB_LONG_48),
        5 => Some(&SWB_LONG_32),
        6 => Some(&SWB_LONG_24),
        7 => Some(&SWB_LONG_24),
        8 => Some(&SWB_LONG_16),
        9 => Some(&SWB_LONG_16),
        10 => Some(&SWB_LONG_16),
        11 => Some(&SWB_LONG_8),
        _ => None,
    }
}

pub fn swb_short(sf_index: usize) -> Option<&'static [u16]> {
    match sf_index {
        0 => Some(&SWB_SHORT_96),
        1 => Some(&SWB_SHORT_96),
        2 => Some(&SWB_SHORT_96),
        3 => Some(&SWB_SHORT_48),
        4 => Some(&SWB_SHORT_48),
        5 => Some(&SWB_SHORT_48),
        6 => Some(&SWB_SHORT_24),
        7 => Some(&SWB_SHORT_24),
        8 => Some(&SWB_SHORT_16),
        9 => Some(&SWB_SHORT_16),
        10 => Some(&SWB_SHORT_16),
        11 => Some(&SWB_SHORT_8),
        _ => None,
    }
}

pub fn tns_max_bands(sf_index: usize, short_window: bool) -> usize {
    const LONG: [usize; 12] = [31, 31, 34, 40, 42, 51, 46, 46, 42, 42, 42, 39];
    const SHORT: [usize; 12] = [9, 9, 10, 14, 14, 14, 14, 14, 14, 14, 14, 14];
    if sf_index > 11 { return 0; }
    if short_window { SHORT[sf_index] } else { LONG[sf_index] }
}

// TNS reflection-coefficient maps, indexed by [2*coef_compress + (coef_res_bits - 3)][raw_coef].
pub const TNS_COEF: [[f32; 16]; 4] = [
    [0.0, 0.4338837391, 0.7818314825, 0.9749279122, -0.984807753, -0.8660254038, -0.6427876097, -0.3420201433, -0.4338837391, -0.7818314825, -0.9749279122, -0.9749279122, -0.984807753, -0.8660254038, -0.6427876097, -0.3420201433],
    [0.0, 0.2079116908, 0.4067366431, 0.5877852523, 0.7431448255, 0.8660254038, 0.9510565163, 0.9945218954, -0.9957341763, -0.9618256432, -0.8951632914, -0.7980172273, -0.6736956436, -0.5264321629, -0.3612416662, -0.1837495178],
    [0.0, 0.4338837391, -0.6427876097, -0.3420201433, 0.9749279122, 0.7818314825, -0.6427876097, -0.3420201433, -0.4338837391, -0.7818314825, -0.6427876097, -0.3420201433, -0.7818314825, -0.4338837391, -0.6427876097, -0.3420201433],
    [0.0, 0.2079116908, 0.4067366431, 0.5877852523, -0.6736956436, -0.5264321629, -0.3612416662, -0.1837495178, 0.9945218954, 0.9510565163, 0.8660254038, 0.7431448255, -0.6736956436, -0.5264321629, -0.3612416662, -0.1837495178],
];
// ===================== PART 4: AAC decoder core A =====================

pub const AAC_SAMPLE_RATES: [u32; 12] = [
    96000, 88200, 64000, 48000, 44100, 32000,
    24000, 22050, 16000, 12000, 11025, 8000,
];

// ---------------------------------------------------------------------
// BitReader
// ---------------------------------------------------------------------

pub struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
    total_bits: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        let total_bits = data.len().saturating_mul(8);
        BitReader { data, bit_pos: 0, total_bits }
    }

    pub fn remaining(&self) -> usize {
        self.total_bits.saturating_sub(self.bit_pos)
    }

    pub fn pos_bits(&self) -> usize {
        self.bit_pos
    }

    pub fn bit(&mut self) -> R<u32> {
        if self.bit_pos >= self.total_bits {
            return Err(corrupt("truncated", "bitstream overrun"));
        }
        let byte_idx = self.bit_pos >> 3;
        let bit_idx = 7 - (self.bit_pos & 7);
        let byte = *self.data.get(byte_idx).ok_or_else(|| corrupt("truncated", "bitstream overrun"))?;
        let bit = (byte >> bit_idx) & 1;
        self.bit_pos += 1;
        Ok(bit as u32)
    }

    pub fn bits(&mut self, n: u32) -> R<u32> {
        if n == 0 {
            return Ok(0);
        }
        if n > 32 {
            return Err(corrupt("invalid_bitstream", "bit read width exceeds 32"));
        }
        if self.remaining() < n as usize {
            return Err(corrupt("truncated", "bitstream overrun"));
        }
        let mut v: u32 = 0;
        for _ in 0..n {
            let b = self.bit()?;
            v = (v << 1) | b;
        }
        Ok(v)
    }

    pub fn skip_bits(&mut self, n: u32) -> R<()> {
        if self.remaining() < n as usize {
            return Err(corrupt("truncated", "bitstream overrun"));
        }
        self.bit_pos += n as usize;
        Ok(())
    }

    pub fn peek_bits(&self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        let byte_idx = self.bit_pos >> 3;
        let bit_off = (self.bit_pos & 7) as u32;
        let mut window: u64 = 0;
        for i in 0..8usize {
            let b = self.data.get(byte_idx + i).copied().unwrap_or(0);
            window = (window << 8) | (b as u64);
        }
        let shifted = window << bit_off;
        (shifted >> (64 - n)) as u32
    }

    pub fn drop_bits(&mut self, n: u32) {
        self.bit_pos += n as usize;
    }
}


// ---------------------------------------------------------------------
// Huffman tables
// ---------------------------------------------------------------------

const HUFF_PEEK: u32 = 12;

pub struct HuffTables {
    pub sf: std::collections::HashMap<(u8, u32), u16>,
    pub cb: [std::collections::HashMap<(u8, u32), u16>; 11], // index 0 => cb1 .. index 10 => cb11
    pub sf_fast: Vec<u32>,
    pub cb_fast: [Vec<u32>; 11],
}

fn build_map(table: &'static [(u32, u8)]) -> std::collections::HashMap<(u8, u32), u16> {
    let mut m = std::collections::HashMap::with_capacity(table.len());
    for (i, &(code, len)) in table.iter().enumerate() {
        if len == 0 {
            continue;
        }
        m.insert((len, code), i as u16);
    }
    m
}

fn build_fast(table: &'static [(u32, u8)]) -> Vec<u32> {
    let mut v = vec![0u32; 1 << HUFF_PEEK];
    for (i, &(code, len)) in table.iter().enumerate() {
        if len == 0 || (len as u32) > HUFF_PEEK {
            continue;
        }
        let shift = HUFF_PEEK - len as u32;
        let start = (code << shift) as usize;
        let end = ((code + 1) << shift) as usize;
        let packed = (i as u32) | ((len as u32) << 16);
        for idx in start..end {
            v[idx] = packed;
        }
    }
    v
}

pub fn build_huff_tables() -> HuffTables {
    HuffTables {
        sf: build_map(&SF_HUFF),
        sf_fast: build_fast(&SF_HUFF),
        cb: [
            build_map(&CB1_HUFF),
            build_map(&CB2_HUFF),
            build_map(&CB3_HUFF),
            build_map(&CB4_HUFF),
            build_map(&CB5_HUFF),
            build_map(&CB6_HUFF),
            build_map(&CB7_HUFF),
            build_map(&CB8_HUFF),
            build_map(&CB9_HUFF),
            build_map(&CB10_HUFF),
            build_map(&CB11_HUFF),
        ],
        cb_fast: [
            build_fast(&CB1_HUFF),
            build_fast(&CB2_HUFF),
            build_fast(&CB3_HUFF),
            build_fast(&CB4_HUFF),
            build_fast(&CB5_HUFF),
            build_fast(&CB6_HUFF),
            build_fast(&CB7_HUFF),
            build_fast(&CB8_HUFF),
            build_fast(&CB9_HUFF),
            build_fast(&CB10_HUFF),
            build_fast(&CB11_HUFF),
        ],
    }
}

fn huff_decode(br: &mut BitReader, map: &std::collections::HashMap<(u8, u32), u16>) -> R<u16> {
    let mut code: u32 = 0;
    for len in 1..=20u8 {
        let b = br.bit()?;
        code = (code << 1) | b;
        if let Some(sym) = map.get(&(len, code)) {
            return Ok(*sym);
        }
    }
    Err(corrupt("invalid_bitstream", "huffman code not found"))
}

fn huff_decode_fast(br: &mut BitReader, fast: &[u32], map: &std::collections::HashMap<(u8, u32), u16>) -> R<u16> {
    let idx = br.peek_bits(HUFF_PEEK) as usize;
    let e = fast[idx];
    let len = e >> 16;
    if len > 0 && (len as usize) <= br.remaining() {
        br.drop_bits(len);
        return Ok((e & 0xFFFF) as u16);
    }
    huff_decode(br, map)
}

fn huff_decode_sf(br: &mut BitReader, tables: &HuffTables) -> R<i32> {
    let sym = huff_decode_fast(br, &tables.sf_fast, &tables.sf)?;
    Ok(sym as i32)
}

fn huff_decode_cb(br: &mut BitReader, tables: &HuffTables, cb: usize) -> R<u16> {
    if cb < 1 || cb > 11 {
        return Err(corrupt("invalid_bitstream", "invalid spectral codebook"));
    }
    huff_decode_fast(br, &tables.cb_fast[cb - 1], &tables.cb[cb - 1])
}

// ---------------------------------------------------------------------
// parse_asc
// ---------------------------------------------------------------------

pub struct AacConfig {
    pub sample_rate: u32,
    pub sf_index: usize,
    pub channels: usize,
}

pub fn parse_asc(asc: &[u8]) -> R<AacConfig> {
    if asc.is_empty() {
        return Err(corrupt("invalid_bitstream", "empty AudioSpecificConfig"));
    }
    let mut br = BitReader::new(asc);

    let mut audio_object_type = br.bits(5)? as u32;
    if audio_object_type == 31 {
        let ext = br.bits(6)?;
        audio_object_type = 32 + ext;
    }
    if audio_object_type != 2 {
        return Err(unsupported("unsupported_profile", "only AAC-LC (object type 2) is supported"));
    }

    let sfi = br.bits(4)? as usize;
    let (sample_rate, sf_index) = if sfi == 15 {
        let rate = br.bits(24)?;
        match AAC_SAMPLE_RATES.iter().position(|&r| r == rate) {
            Some(idx) => (rate, idx),
            None => return Err(unsupported("unsupported_sample_rate", "explicit sample rate not in standard table")),
        }
    } else {
        if sfi > 11 {
            return Err(unsupported("unsupported_sample_rate", "sampling frequency index out of range"));
        }
        (AAC_SAMPLE_RATES[sfi], sfi)
    };

    let chan_cfg = br.bits(4)?;
    if chan_cfg != 1 && chan_cfg != 2 {
        return Err(unsupported("unsupported_channel_config", "only mono/stereo channel configs are supported"));
    }
    let channels = chan_cfg as usize;

    // GASpecificConfig
    let frame_length_flag = br.bit()?;
    if frame_length_flag != 0 {
        return Err(unsupported("unsupported_frame_length", "960-sample frame length not supported"));
    }
    let depends_on_core = br.bit()?;
    if depends_on_core != 0 {
        br.skip_bits(14)?;
    }
    let _extension_flag = br.bit()?;

    Ok(AacConfig { sample_rate, sf_index, channels })
}

// ---------------------------------------------------------------------
// ICS info
// ---------------------------------------------------------------------

pub struct IcsInfo {
    pub window_sequence: u8,
    pub window_shape: u8,
    pub max_sfb: usize,
    pub num_windows: usize,
    pub group_lengths: Vec<usize>,
    pub swb_offsets: Vec<u16>,
}

impl Clone for IcsInfo {
    fn clone(&self) -> Self {
        IcsInfo {
            window_sequence: self.window_sequence,
            window_shape: self.window_shape,
            max_sfb: self.max_sfb,
            num_windows: self.num_windows,
            group_lengths: self.group_lengths.clone(),
            swb_offsets: self.swb_offsets.clone(),
        }
    }
}

pub fn parse_ics_info(br: &mut BitReader, cfg: &AacConfig) -> R<IcsInfo> {
    let _reserved = br.bit()?;
    let window_sequence = br.bits(2)? as u8;
    let window_shape = br.bit()? as u8;

    let (max_sfb_raw, num_windows, group_lengths, swb_offsets_opt);

    if window_sequence == 2 {
        let msfb = br.bits(4)? as usize;
        let nw = 8usize;
        let grouping = br.bits(7)?;
        let mut groups: Vec<usize> = vec![1];
        for i in 0..7u32 {
            let bitval = (grouping >> (6 - i)) & 1;
            if bitval == 1 {
                if let Some(last) = groups.last_mut() {
                    *last += 1;
                }
            } else {
                groups.push(1);
            }
        }
        max_sfb_raw = msfb;
        num_windows = nw;
        group_lengths = groups;
        swb_offsets_opt = swb_short(cfg.sf_index).map(|s| s.to_vec());
    } else {
        let msfb = br.bits(6)? as usize;
        let predictor_present = br.bit()?;
        if predictor_present != 0 {
            return Err(unsupported("unsupported_prediction", "AAC prediction not supported"));
        }
        max_sfb_raw = msfb;
        num_windows = 1;
        group_lengths = vec![1];
        swb_offsets_opt = swb_long(cfg.sf_index).map(|s| s.to_vec());
    }

    let swb_offsets = match swb_offsets_opt {
        Some(v) => v,
        None => return Err(unsupported("unsupported_sample_rate", "no scalefactor band table for this sample rate")),
    };

    let num_bands = swb_offsets.len().saturating_sub(1);
    let max_sfb = if max_sfb_raw > num_bands { num_bands } else { max_sfb_raw };

    Ok(IcsInfo {
        window_sequence,
        window_shape,
        max_sfb,
        num_windows,
        group_lengths,
        swb_offsets,
    })
}

// ---------------------------------------------------------------------
// TNS
// ---------------------------------------------------------------------

pub struct TnsFilterCfg {
    pub length_bands: usize,
    pub order: usize,
    pub direction: bool,
    pub coef_compress: bool,
    pub coefs: Vec<i32>,
}

impl Clone for TnsFilterCfg {
    fn clone(&self) -> Self {
        TnsFilterCfg {
            length_bands: self.length_bands,
            order: self.order,
            direction: self.direction,
            coef_compress: self.coef_compress,
            coefs: self.coefs.clone(),
        }
    }
}

pub struct TnsData {
    pub present: bool,
    pub coef_res_bits: usize,
    pub filters: Vec<Vec<TnsFilterCfg>>,
}

const TNS_MAX_ORDER_LONG: usize = 12;
const TNS_MAX_ORDER_SHORT: usize = 7;

fn parse_tns_data(br: &mut BitReader, info: &IcsInfo) -> R<TnsData> {
    let is_short = info.window_sequence == 2;
    let n_windows = info.num_windows;
    let mut filters: Vec<Vec<TnsFilterCfg>> = Vec::with_capacity(n_windows);
    let mut coef_res_bits_out = 3usize;

    for _w in 0..n_windows {
        let n_filt = if is_short { br.bits(1)? } else { br.bits(2)? };
        let mut window_filters: Vec<TnsFilterCfg> = Vec::new();
        if n_filt > 0 {
            let coef_res = br.bit()?;
            let coef_res_bits = coef_res as usize + 3;
            coef_res_bits_out = coef_res_bits;
            for _f in 0..n_filt {
                let length_bands = if is_short { br.bits(4)? as usize } else { br.bits(6)? as usize };
                let order = if is_short { br.bits(3)? as usize } else { br.bits(5)? as usize };
                let max_order = if is_short { TNS_MAX_ORDER_SHORT } else { TNS_MAX_ORDER_LONG };
                if order > max_order {
                    return Err(corrupt("invalid_bitstream", "TNS filter order too large"));
                }
                let mut direction = false;
                let mut coef_compress = false;
                let mut coefs: Vec<i32> = Vec::with_capacity(order);
                if order > 0 {
                    direction = br.bit()? != 0;
                    coef_compress = br.bit()? != 0;
                    let coef_bits = coef_res_bits - (coef_compress as usize);
                    if coef_bits == 0 || coef_bits > 32 {
                        return Err(corrupt("invalid_bitstream", "invalid TNS coef bit width"));
                    }
                    for _i in 0..order {
                        let v = br.bits(coef_bits as u32)? as i32;
                        coefs.push(v);
                    }
                }
                window_filters.push(TnsFilterCfg { length_bands, order, direction, coef_compress, coefs });
            }
        }
        filters.push(window_filters);
    }

    Ok(TnsData { present: true, coef_res_bits: coef_res_bits_out, filters })
}

// ---------------------------------------------------------------------
// IcsData / decode_ics
// ---------------------------------------------------------------------

pub struct IcsData {
    pub info: IcsInfo,
    pub global_gain: i32,
    pub sect_cb: Vec<Vec<u8>>,
    pub sf: Vec<Vec<i32>>,
    pub spec: [f32; 1024],
    pub tns: TnsData,
}

fn section_data(
    br: &mut BitReader,
    info: &IcsInfo,
) -> R<Vec<Vec<u8>>> {
    let is_short = info.window_sequence == 2;
    let sect_len_bits: u32 = if is_short { 3 } else { 5 };
    let escape: u32 = if is_short { 7 } else { 31 };
    let max_sfb = info.max_sfb;

    let mut sect_cb: Vec<Vec<u8>> = Vec::with_capacity(info.group_lengths.len());

    for _g in 0..info.group_lengths.len() {
        let mut bands: Vec<u8> = vec![0u8; max_sfb];
        let mut sfb = 0usize;
        // bound the number of sections to avoid infinite loops on malformed data
        let mut guard = 0usize;
        while sfb < max_sfb {
            guard += 1;
            if guard > max_sfb + 4096 {
                return Err(corrupt("invalid_bitstream", "section data did not terminate"));
            }
            let cb = br.bits(4)? as u8;
            if cb == 12 {
                return Err(corrupt("invalid_bitstream", "reserved codebook value 12"));
            }
            let mut sect_len: usize = 0;
            loop {
                let v = br.bits(sect_len_bits)?;
                sect_len += v as usize;
                if v != escape {
                    break;
                }
            }
            if sfb + sect_len > max_sfb {
                return Err(corrupt("invalid_bitstream", "section length exceeds max_sfb"));
            }
            for i in 0..sect_len {
                bands[sfb + i] = cb;
            }
            sfb += sect_len;
            if sect_len == 0 {
                // avoid stalling on zero-length sections forever
                if guard > max_sfb + 4096 {
                    return Err(corrupt("invalid_bitstream", "section data stalled"));
                }
            }
        }
        sect_cb.push(bands);
    }

    Ok(sect_cb)
}

fn decode_scale_factors(
    br: &mut BitReader,
    info: &IcsInfo,
    sect_cb: &Vec<Vec<u8>>,
    global_gain: i32,
    tables: &HuffTables,
) -> R<Vec<Vec<i32>>> {
    let max_sfb = info.max_sfb;
    let mut sf: Vec<Vec<i32>> = Vec::with_capacity(sect_cb.len());

    let mut sf_state = global_gain;
    let mut noise_state: i32 = 0;
    let mut noise_first = true;
    let mut is_state: i32 = 0;

    for g in 0..sect_cb.len() {
        let mut band_sf: Vec<i32> = vec![0i32; max_sfb];
        for sfb in 0..max_sfb {
            let cb = *sect_cb[g].get(sfb).unwrap_or(&0);
            match cb {
                0 => {
                    band_sf[sfb] = 0;
                }
                1..=11 => {
                    let delta = huff_decode_sf(br, tables)?;
                    sf_state += delta - 60;
                    band_sf[sfb] = sf_state;
                }
                13 => {
                    if noise_first {
                        noise_first = false;
                        let v = br.bits(9)? as i32;
                        noise_state = global_gain - 90 + (v - 256);
                    } else {
                        let delta = huff_decode_sf(br, tables)?;
                        noise_state += delta - 60;
                    }
                    band_sf[sfb] = noise_state;
                }
                14 | 15 => {
                    let delta = huff_decode_sf(br, tables)?;
                    is_state += delta - 60;
                    band_sf[sfb] = is_state;
                }
                _ => {
                    return Err(corrupt("invalid_bitstream", "invalid codebook in scalefactor parsing"));
                }
            }
        }
        sf.push(band_sf);
    }

    Ok(sf)
}

fn ipow_u32(base: u32, exp: u32) -> u64 {
    let mut result: u64 = 1;
    let mut b: u64 = base as u64;
    let mut e = exp;
    while e > 0 {
        if e & 1 == 1 {
            result = result.saturating_mul(b);
        }
        b = b.saturating_mul(b);
        e >>= 1;
        if result > (1u64 << 40) {
            // guard against runaway growth for malformed dim/base values
            break;
        }
    }
    result
}

fn requant_mag(v: u32) -> f32 {
    static TBL: std::sync::OnceLock<Vec<f32>> = std::sync::OnceLock::new();
    let t = TBL.get_or_init(|| {
        let mut v = Vec::with_capacity(4097);
        for i in 0..=4096u32 { v.push((i as f32).powf(4.0 / 3.0)); }
        v
    });
    if (v as usize) < t.len() { t[v as usize] } else { (v as f32).powf(4.0 / 3.0) }
}

pub fn decode_ics(
    br: &mut BitReader,
    cfg: &AacConfig,
    common_info: Option<IcsInfo>,
    tables: &HuffTables,
    rng: &mut u32,
) -> R<IcsData> {
    let global_gain = br.bits(8)? as i32;

    let info = match common_info {
        Some(i) => i,
        None => parse_ics_info(br, cfg)?,
    };

    let is_short = info.window_sequence == 2;
    let window_size = 128usize;

    // Section data
    let sect_cb = section_data(br, &info)?;

    // Scalefactor data
    let sf = decode_scale_factors(br, &info, &sect_cb, global_gain, tables)?;

    // Pulse data
    let mut pulses: Vec<(usize, i32)> = Vec::new();
    let pulse_data_present = br.bit()?;
    if pulse_data_present != 0 {
        let number_pulse = br.bits(2)? as usize;
        let pulse_start_sfb = br.bits(5)? as usize;

        let num_bands = info.swb_offsets.len().saturating_sub(1);
        let start_idx = if pulse_start_sfb < num_bands { pulse_start_sfb } else { num_bands };
        let mut pos: usize = *info.swb_offsets.get(start_idx).unwrap_or(&0) as usize;

        for _i in 0..=number_pulse {
            let pulse_offset = br.bits(5)? as usize;
            let pulse_amp = br.bits(4)? as i32;
            pos += pulse_offset;
            if pos < window_size || !is_short {
                if pos < 1024 {
                    pulses.push((pos, pulse_amp));
                }
            }
        }
    }

    // TNS data
    let tns_present = br.bit()?;
    let tns = if tns_present != 0 {
        parse_tns_data(br, &info)?
    } else {
        TnsData { present: false, coef_res_bits: 3, filters: Vec::new() }
    };

    // gain control
    let gain_control_present = br.bit()?;
    if gain_control_present != 0 {
        return Err(unsupported("unsupported_gain_control", "gain control (SSR) not supported"));
    }

    // Spectral data
    let mut int_spec: Vec<i32> = vec![0i32; 1024];

    let num_windows = info.num_windows;
    let mut group_start_window = 0usize;

    for (g, glen) in info.group_lengths.iter().enumerate() {
        let glen = *glen;
        for sfb in 0..info.max_sfb {
            let cb = *sect_cb.get(g).and_then(|v| v.get(sfb)).unwrap_or(&0);
            if cb == 0 || cb == 13 || cb == 14 || cb == 15 {
                continue;
            }
            let book = match spectral_book(cb as usize) {
                Some(b) => b,
                None => return Err(corrupt("invalid_bitstream", "unknown spectral codebook")),
            };
            let band_start = *info.swb_offsets.get(sfb).unwrap_or(&0) as usize;
            let band_end = *info.swb_offsets.get(sfb + 1).unwrap_or(&(band_start as u16)) as usize;
            if band_end < band_start {
                return Err(corrupt("invalid_bitstream", "invalid band offsets"));
            }
            let band_len = band_end - band_start;
            if band_len == 0 {
                continue;
            }
            if book.dim == 0 {
                return Err(corrupt("invalid_bitstream", "invalid huffman dim"));
            }
            let n_tuples = band_len / book.dim;

            let mut divisors = [0u64; 4];
            for i in 0..book.dim {
                divisors[i] = ipow_u32(book.base, (book.dim - 1 - i) as u32);
            }

            for w in 0..glen {
                let base_win = group_start_window + w;
                if base_win >= num_windows {
                    return Err(corrupt("invalid_bitstream", "window index out of range"));
                }
                let slice_start = if is_short { base_win * window_size } else { 0 };

                for _t in 0..n_tuples {
                    let symbol = huff_decode_cb(br, tables, cb as usize)? as u32;

                    let mut digits = [0i32; 4];
                    let mut remaining_sym = symbol as u64;
                    for i in 0..book.dim {
                        let divisor = divisors[i];
                        let d = if divisor > 0 { (remaining_sym / divisor) as i32 } else { 0 };
                        digits[i] = d;
                        if divisor > 0 {
                            remaining_sym %= divisor;
                        }
                    }

                    let mut values = [0i32; 4];
                    if book.signed {
                        let offset = ((book.base - 1) / 2) as i32;
                        for i in 0..book.dim {
                            values[i] = digits[i] - offset;
                        }
                    } else {
                        for i in 0..book.dim {
                            values[i] = digits[i];
                        }
                    }

                    if !book.signed {
                        if book.escape {
                            // Book 11: first all sign bits, then escape sequences
                            let mut signs = [1i32; 4];
                            for i in 0..book.dim {
                                if values[i] != 0 {
                                    let s = br.bit()?;
                                    if s == 1 {
                                        signs[i] = -1;
                                    }
                                }
                            }
                            for i in 0..book.dim {
                                let mag = values[i];
                                if mag == 16 {
                                    let mut esc_i: i32 = 4;
                                    loop {
                                        let b = br.bit()?;
                                        if b == 0 {
                                            break;
                                        }
                                        esc_i += 1;
                                        if esc_i > 15 {
                                            return Err(corrupt("invalid_bitstream", "TNS/escape sequence too long"));
                                        }
                                    }
                                    let off = br.bits(esc_i as u32)? as i32;
                                    let magnitude = (1i32 << esc_i) + off;
                                    values[i] = signs[i] * magnitude;
                                } else {
                                    values[i] = signs[i] * mag;
                                }
                            }
                        } else {
                            for i in 0..book.dim {
                                if values[i] != 0 {
                                    let s = br.bit()?;
                                    if s == 1 {
                                        values[i] = -values[i];
                                    }
                                }
                            }
                        }
                    }

                    for i in 0..book.dim {
                        let coeff_pos_in_win = band_start + (_t * book.dim) + i;
                        if coeff_pos_in_win >= window_size.max(band_end) {
                            // shouldn't generally happen given band bounds; guard anyway
                        }
                        let abs_pos = slice_start + coeff_pos_in_win;
                        if abs_pos < 1024 {
                            int_spec[abs_pos] = values[i];
                        }
                    }
                }
            }
        }
        group_start_window += glen;
    }

    // Apply pulses to window 0
    for (pos, amp) in &pulses {
        if let Some(q) = int_spec.get_mut(*pos) {
            if *q >= 0 {
                *q += *amp;
            } else {
                *q -= *amp;
            }
        }
    }

    // Inverse quantization + PNS
    let mut spec = [0f32; 1024];
    group_start_window = 0;
    for (g, glen) in info.group_lengths.iter().enumerate() {
        let glen = *glen;
        for sfb in 0..info.max_sfb {
            let cb = *sect_cb.get(g).and_then(|v| v.get(sfb)).unwrap_or(&0);
            let band_start = *info.swb_offsets.get(sfb).unwrap_or(&0) as usize;
            let band_end = *info.swb_offsets.get(sfb + 1).unwrap_or(&(band_start as u16)) as usize;
            if band_end < band_start || band_end > window_size.max(1024) {
                continue;
            }
            let sf_val = *sf.get(g).and_then(|v| v.get(sfb)).unwrap_or(&0);
            let scale = 2f32.powf(0.25 * (sf_val as f32 - 100.0));

            for w in 0..glen {
                let base_win = group_start_window + w;
                if base_win >= num_windows {
                    continue;
                }
                let slice_start = if is_short { base_win * window_size } else { 0 };

                if cb >= 1 && cb <= 11 {
                    for k in band_start..band_end {
                        let abs_pos = slice_start + k;
                        if abs_pos >= 1024 {
                            continue;
                        }
                        let q = int_spec[abs_pos];
                        if q != 0 {
                            let sign = if q < 0 { -1.0f32 } else { 1.0f32 };
                            let mag = requant_mag(q.unsigned_abs());
                            spec[abs_pos] = sign * mag * scale;
                        } else {
                            spec[abs_pos] = 0.0;
                        }
                    }
                } else if cb == 13 {
                    // PNS
                    let band_len = band_end.saturating_sub(band_start);
                    if band_len == 0 {
                        continue;
                    }
                    let start_abs = slice_start + band_start;
                    let end_abs = (slice_start + band_end).min(1024);
                    if start_abs >= end_abs {
                        continue;
                    }
                    let mut buf: Vec<f32> = Vec::with_capacity(end_abs - start_abs);
                    for _ in start_abs..end_abs {
                        *rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                        let v = (((*rng >> 8) & 0xFFFF) as f32 / 32768.0) - 1.0;
                        buf.push(v);
                    }
                    let mut energy: f64 = 0.0;
                    for v in &buf {
                        energy += (*v as f64) * (*v as f64);
                    }
                    let target_total = 2f64.powf(0.5 * (sf_val as f64));
                    let gain = if energy > 1e-20 {
                        (target_total / energy).sqrt() as f32
                    } else {
                        0.0
                    };
                    for (idx, v) in buf.iter().enumerate() {
                        spec[start_abs + idx] = v * gain;
                    }
                }
                // cb 14/15 (intensity) handled in apply_ms_intensity (PART 5)
            }
        }
        group_start_window += glen;
    }

    Ok(IcsData {
        info,
        global_gain,
        sect_cb,
        sf,
        spec,
        tns,
    })
}
// ===================== PART 5: AAC decoder core B =====================

use std::f32::consts::PI;

// ---------------------------------------------------------------------
// TNS
// ---------------------------------------------------------------------

pub fn apply_tns(ics: &mut IcsData, sf_index: usize) {
    if !ics.tns.present {
        return;
    }
    let is_short = ics.info.window_sequence == 2;
    let num_windows = ics.info.num_windows;
    let num_swb = if ics.info.swb_offsets.len() >= 1 {
        ics.info.swb_offsets.len() - 1
    } else {
        0
    };
    if num_swb == 0 {
        return;
    }
    let mmm_bands = tns_max_bands(sf_index, is_short);
    let mmm = mmm_bands.min(ics.info.max_sfb);

    let win_len: usize = if is_short { 128 } else { 1024 };

    for w in 0..num_windows {
        if w >= ics.tns.filters.len() {
            continue;
        }
        let filters = ics.tns.filters[w].clone();
        let base = if is_short { w * 128 } else { 0 };
        if base + win_len > 1024 {
            continue;
        }

        let mut bottom = num_swb;
        for filt in &filters {
            let top = bottom;
            bottom = if filt.length_bands > top {
                0
            } else {
                top - filt.length_bands
            };
            if filt.order == 0 {
                continue;
            }
            let idx_bottom = bottom.min(mmm);
            let idx_top = top.min(mmm);
            if idx_bottom >= ics.info.swb_offsets.len() || idx_top >= ics.info.swb_offsets.len() {
                continue;
            }
            let start = ics.info.swb_offsets[idx_bottom] as usize;
            let end = ics.info.swb_offsets[idx_top] as usize;
            if end <= start {
                continue;
            }
            let start = start.min(win_len);
            let end = end.min(win_len);
            if end <= start {
                continue;
            }

            let order = filt.order;
            let mut tmp2 = vec![0.0f32; order];
            let table_idx = 2 * (filt.coef_compress as usize) + (ics.tns.coef_res_bits.saturating_sub(3));
            if table_idx >= TNS_COEF.len() {
                continue;
            }
            let row = &TNS_COEF[table_idx];
            for i in 0..order {
                let ci = *filt.coefs.get(i).unwrap_or(&0);
                let ci = if ci < 0 { 0 } else { ci as usize };
                let ci = ci.min(row.len().saturating_sub(1));
                tmp2[i] = row[ci];
            }

            let mut a = vec![0.0f32; order + 1];
            a[0] = 1.0;
            for m in 1..=order {
                a[m] = tmp2[m - 1];
                let mut b = vec![0.0f32; m];
                for i in 1..m {
                    b[i] = a[i] + a[m] * a[m - i];
                }
                for i in 1..m {
                    a[i] = b[i];
                }
            }

            let region_len = end - start;
            let mut x = vec![0.0f32; region_len];
            for i in 0..region_len {
                x[i] = ics.spec[base + start + i];
            }
            let mut y = vec![0.0f32; region_len];

            if !filt.direction {
                for n in 0..region_len {
                    let mut acc = x[n];
                    for j in 1..=order {
                        if n >= j {
                            acc -= a[j] * y[n - j];
                        }
                    }
                    y[n] = acc;
                }
            } else {
                for n in (0..region_len).rev() {
                    let mut acc = x[n];
                    for j in 1..=order {
                        if n + j < region_len {
                            acc -= a[j] * y[n + j];
                        }
                    }
                    y[n] = acc;
                }
            }

            for i in 0..region_len {
                ics.spec[base + start + i] = y[i];
            }
        }
    }
}

// ---------------------------------------------------------------------
// M/S and intensity stereo
// ---------------------------------------------------------------------

pub fn apply_ms_intensity(
    left: &mut IcsData,
    right: &mut IcsData,
    ms_mask_present: u8,
    ms_used: &[Vec<bool>],
) {
    let info = &left.info;
    let max_sfb = info.max_sfb;
    let groups = info.group_lengths.len();
    let is_short = info.window_sequence == 2;

    let mut win_base = 0usize;
    for g in 0..groups {
        let glen = *info.group_lengths.get(g).unwrap_or(&0);
        if g >= left.sect_cb.len() || g >= right.sect_cb.len() {
            win_base += glen;
            continue;
        }
        for sfb in 0..max_sfb {
            if sfb + 1 >= info.swb_offsets.len() {
                break;
            }
            let band_start = info.swb_offsets[sfb] as usize;
            let band_end = info.swb_offsets[sfb + 1] as usize;
            let r_cb = *right.sect_cb[g].get(sfb).unwrap_or(&0);
            let l_cb = *left.sect_cb[g].get(sfb).unwrap_or(&0);

            if r_cb == 14 || r_cb == 15 {
                let sf_val = *right.sf[g].get(sfb).unwrap_or(&0);
                let band_ms = ms_mask_present == 2
                    || (ms_mask_present == 1 && ms_used[g].get(sfb).copied().unwrap_or(false));
                let mut factor = 2f32.powf(0.25 * (sf_val as f32 - 100.0));
                if r_cb == 14 {
                    factor = -factor;
                }
                if band_ms {
                    factor = -factor;
                }
                for wi in 0..glen {
                    let w = win_base + wi;
                    let base = if is_short { w * 128 } else { 0 };
                    for k in band_start..band_end {
                        let idx = base + k;
                        if idx < 1024 {
                            right.spec[idx] = left.spec[idx] * factor;
                        }
                    }
                }
            } else {
                let do_ms = ms_mask_present == 2
                    || (ms_mask_present == 1
                        && ms_used
                            .get(g)
                            .and_then(|row| row.get(sfb))
                            .copied()
                            .unwrap_or(false));
                if do_ms && (1..=11).contains(&l_cb) && (1..=11).contains(&r_cb) {
                    for wi in 0..glen {
                        let w = win_base + wi;
                        let base = if is_short { w * 128 } else { 0 };
                        for k in band_start..band_end {
                            let idx = base + k;
                            if idx < 1024 {
                                let l = left.spec[idx];
                                let r = right.spec[idx];
                                left.spec[idx] = l + r;
                                right.spec[idx] = l - r;
                            }
                        }
                    }
                }
            }
        }
        win_base += glen;
    }
}

// ---------------------------------------------------------------------
// Windowing + IMDCT
// ---------------------------------------------------------------------

fn bessel_i0(x: f32) -> f32 {
    let mut sum = 1.0f64;
    let mut term = 1.0f64;
    let xd = x as f64;
    let mut k = 1i64;
    loop {
        term *= (xd / 2.0) * (xd / 2.0) / (k as f64 * k as f64);
        sum += term;
        k += 1;
        if term.abs() < 1e-12 * sum.abs() || k > 200 {
            break;
        }
    }
    sum as f32
}

pub fn sine_slope(half: usize) -> Vec<f32> {
    let mut w = vec![0.0f32; half];
    if half == 0 {
        return w;
    }
    for i in 0..half {
        w[i] = ((PI / (2.0 * half as f32)) * (i as f32 + 0.5)).sin();
    }
    w
}

pub fn kbd_slope(half: usize, alpha: f32) -> Vec<f32> {
    if half == 0 {
        return Vec::new();
    }
    let m = half + 1;
    let mut w_raw = vec![0.0f32; m];
    for i in 0..m {
        let t = (2.0 * i as f32) / ((m - 1) as f32) - 1.0;
        let arg = 1.0 - t * t;
        let arg = if arg < 0.0 { 0.0 } else { arg };
        w_raw[i] = bessel_i0(PI * alpha * arg.sqrt());
    }
    let total: f32 = w_raw.iter().sum();
    let mut out = vec![0.0f32; half];
    let mut running = 0.0f32;
    for i in 0..half {
        running += w_raw[i];
        let v = if total > 0.0 { running / total } else { 0.0 };
        out[i] = v.max(0.0).sqrt();
    }
    out
}

pub fn slope(half: usize, shape: u8, alpha: f32) -> Vec<f32> {
    match shape {
        1 => kbd_slope(half, alpha),
        _ => sine_slope(half),
    }
}

fn slope_cached(half: usize, shape: u8, alpha: f32) -> &'static [f32] {
    static SLOPES: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<(usize, u8, u32), &'static [f32]>>,
    > = std::sync::OnceLock::new();

    let map = SLOPES.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let key = (half, shape, alpha.to_bits());

    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&v) = guard.get(&key) {
        return v;
    }

    let computed = slope(half, shape, alpha);
    let leaked: &'static [f32] = Box::leak(computed.into_boxed_slice());
    guard.insert(key, leaked);
    leaked
}

fn fft_positive(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    if n < 2 {
        return;
    }
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2usize;
    while len <= n {
        let half = len / 2;
        let ang_unit = 2.0 * std::f64::consts::PI / (len as f64);
        let wlen_r = ang_unit.cos();
        let wlen_i = ang_unit.sin();
        let mut start = 0usize;
        while start < n {
            let mut wr = 1.0f64;
            let mut wi = 0.0f64;
            for k in 0..half {
                let i1 = start + k;
                let i2 = start + k + half;
                let ur = re[i1];
                let ui = im[i1];
                let vr = re[i2] * wr - im[i2] * wi;
                let vi = re[i2] * wi + im[i2] * wr;
                re[i1] = ur + vr;
                im[i1] = ui + vi;
                re[i2] = ur - vr;
                im[i2] = ui - vi;

                let nwr = wr * wlen_r - wi * wlen_i;
                let nwi = wr * wlen_i + wi * wlen_r;
                wr = nwr;
                wi = nwi;
            }
            start += len;
        }
        len <<= 1;
    }
}

pub fn imdct(input: &[f32]) -> Vec<f32> {
    use std::f64::consts::PI;
    let m = input.len();
    if m == 0 {
        return Vec::new();
    }
    let out_len = 2 * m;
    let s = (2.0 / (out_len as f64)) * (1.0 / 32768.0);
    if m.is_power_of_two() && m >= 16 {
        let n = out_len;
        let c = (m as f64 + 1.0) / 2.0;
        let mut re = vec![0.0f64; n];
        let mut im = vec![0.0f64; n];

        let step_angle = PI * c / (m as f64);
        let step_r = step_angle.cos();
        let step_i = step_angle.sin();
        let mut rr = 1.0f64;
        let mut ri = 0.0f64;
        for k in 0..m {
            let xk = input[k] as f64;
            re[k] = xk * rr;
            im[k] = xk * ri;

            let nrr = rr * step_r - ri * step_i;
            let nri = rr * step_i + ri * step_r;
            rr = nrr;
            ri = nri;
        }

        fft_positive(&mut re, &mut im);

        let mut out = vec![0.0f32; n];
        let q0_angle = PI * c / (2.0 * m as f64);
        let mut qr = q0_angle.cos();
        let mut qi = q0_angle.sin();
        let step2_angle = PI / (n as f64);
        let step2_r = step2_angle.cos();
        let step2_i = step2_angle.sin();
        for nn in 0..n {
            let val = s * (qr * re[nn] - qi * im[nn]);
            out[nn] = val as f32;

            let nqr = qr * step2_r - qi * step2_i;
            let nqi = qr * step2_i + qi * step2_r;
            qr = nqr;
            qi = nqi;
        }
        out
    } else {
        let mut out = vec![0.0f32; out_len];
        let m_f = m as f64;
        for n in 0..out_len {
            let mut acc = 0.0f64;
            let base = (n as f64) + 0.5 + m_f / 2.0;
            for k in 0..m {
                let xk = input[k] as f64;
                let angle = (PI / m_f) * base * (k as f64 + 0.5);
                acc += xk * angle.cos();
            }
            out[n] = (s * acc) as f32;
        }
        out
    }
}

pub struct ChanState {
    pub prev_window_shape: u8,
    pub overlap: [f32; 1024],
}

impl ChanState {
    pub fn new() -> Self {
        ChanState {
            prev_window_shape: 0,
            overlap: [0.0f32; 1024],
        }
    }
}

pub fn filterbank(ics: &IcsData, state: &mut ChanState) -> [f32; 1024] {
    let mut frame = [0.0f32; 2048];

    match ics.info.window_sequence {
        0 => {
            // ONLY_LONG
            let coeffs = &ics.spec[0..1024];
            let out = imdct(coeffs);
            let left = slope_cached(1024, state.prev_window_shape, 4.0);
            let rise = slope_cached(1024, ics.info.window_shape, 4.0);
            for i in 0..1024 {
                frame[i] = out[i] * *left.get(i).unwrap_or(&1.0);
            }
            for i in 0..1024 {
                let w = *rise.get(1023 - i).unwrap_or(&1.0);
                frame[1024 + i] = out[1024 + i] * w;
            }
        }
        1 => {
            // LONG_START
            let coeffs = &ics.spec[0..1024];
            let out = imdct(coeffs);
            let left = slope_cached(1024, state.prev_window_shape, 4.0);
            for i in 0..1024 {
                frame[i] = out[i] * *left.get(i).unwrap_or(&1.0);
            }
            for i in 1024..1472 {
                frame[i] = out[i];
            }
            let rise = slope_cached(128, ics.info.window_shape, 6.0);
            for j in 0..128 {
                let w = *rise.get(127 - j).unwrap_or(&0.0);
                frame[1472 + j] = out[1472 + j] * w;
            }
            for i in 1600..2048 {
                frame[i] = 0.0;
            }
        }
        2 => {
            // EIGHT_SHORT
            let rise = slope_cached(128, ics.info.window_shape, 6.0);
            let mut win = vec![0.0f32; 256];
            for i in 0..128 {
                win[i] = *rise.get(i).unwrap_or(&0.0);
                win[255 - i] = *rise.get(i).unwrap_or(&0.0);
            }
            for s in 0..8 {
                let start = s * 128;
                if start + 128 > 1024 {
                    continue;
                }
                let coeffs = &ics.spec[start..start + 128];
                let out = imdct(coeffs);
                let off = 448 + s * 128;
                for i in 0..256 {
                    if off + i < 2048 {
                        frame[off + i] += out[i] * win[i];
                    }
                }
            }
        }
        3 => {
            // LONG_STOP
            let coeffs = &ics.spec[0..1024];
            let out = imdct(coeffs);
            for i in 0..448 {
                frame[i] = 0.0;
            }
            let rise_prev = slope_cached(128, state.prev_window_shape, 6.0);
            for j in 0..128 {
                let w = *rise_prev.get(j).unwrap_or(&0.0);
                frame[448 + j] = out[448 + j] * w;
            }
            for i in 576..1024 {
                frame[i] = out[i];
            }
            let rise = slope_cached(1024, ics.info.window_shape, 4.0);
            for i in 0..1024 {
                let w = *rise.get(1023 - i).unwrap_or(&1.0);
                frame[1024 + i] = out[1024 + i] * w;
            }
        }
        _ => {}
    }

    let mut output = [0.0f32; 1024];
    for i in 0..1024 {
        output[i] = frame[i] + state.overlap[i];
    }
    for i in 0..1024 {
        state.overlap[i] = frame[1024 + i];
    }
    state.prev_window_shape = ics.info.window_shape;
    output
}

// ---------------------------------------------------------------------
// Element helpers
// ---------------------------------------------------------------------

fn skip_data_stream_element(br: &mut BitReader) -> R<()> {
    let _tag = br.bits(4)?;
    let aligned = br.bit()?;
    let mut count = br.bits(8)? as u32;
    if count == 255 {
        count += br.bits(16)?;
    }
    if aligned != 0 {
        let pos = br.pos_bits();
        let pad = (8 - (pos % 8)) % 8;
        if pad > 0 {
            br.skip_bits(pad as u32)?;
        }
    }
    br.skip_bits(count * 8)
}

fn handle_fill_element(br: &mut BitReader) -> R<()> {
    let mut count = br.bits(4)? as u32;
    if count == 15 {
        let extra = br.bits(8)?;
        count = count.wrapping_add(extra).wrapping_sub(1);
    }
    if count == 0 {
        return Ok(());
    }
    let total_bits = count * 8;
    if total_bits < 4 {
        return br.skip_bits(total_bits);
    }
    let ext_type = br.bits(4)?;
    if ext_type == 13 || ext_type == 14 {
        return Err(unsupported(
            "unsupported_extension",
            "SBR extension in fill element (HE-AAC) is not supported",
        ));
    }
    br.skip_bits(total_bits - 4)
}

// ---------------------------------------------------------------------
// decode_aac
// ---------------------------------------------------------------------

pub struct DecodedTrack { pub sample_rate: u32, pub channels: usize,
    pub pcm: Vec<Vec<f32>>, pub frames_decoded: usize, pub priming_skipped: usize }

pub fn decode_aac(track: &AudioTrackData) -> R<DecodedTrack> {
    if track.asc.is_empty() {
        return Err(unsupported(
            "missing_decoder_config",
            "AudioSpecificConfig is empty; cannot decode AAC",
        ));
    }
    let cfg = parse_asc(&track.asc)?;
    if cfg.channels == 0 {
        return Err(corrupt("invalid_bitstream", "zero channels in ASC"));
    }

    let tables = build_huff_tables();

    let mut states: Vec<ChanState> = (0..cfg.channels).map(|_| ChanState::new()).collect();
    let mut rngs: Vec<u32> = (0..cfg.channels)
        .map(|c| 0x0000_0001u32.wrapping_add(c as u32))
        .collect();
    let mut outputs: Vec<Vec<f32>> = (0..cfg.channels).map(|_| Vec::new()).collect();

    let mut frames_decoded: usize = 0;

    for sample in &track.samples {
        let mut br = BitReader::new(sample);
        let mut cursor: usize = 0;

        loop {
            if br.remaining() < 3 {
                break;
            }
            let id = br.bits(3)?;
            match id {
                7 => break,
                0 => {
                    // SCE
                    let _tag = br.bits(4)?;
                    if cursor >= cfg.channels {
                        return Err(corrupt("invalid_bitstream", "too many channel elements (SCE)"));
                    }
                    let mut ics = decode_ics(&mut br, &cfg, None, &tables, &mut rngs[cursor])?;
                    apply_tns(&mut ics, cfg.sf_index);
                    let pcm = filterbank(&ics, &mut states[cursor]);
                    outputs[cursor].extend_from_slice(&pcm);
                    cursor += 1;
                }
                1 => {
                    // CPE
                    let _tag = br.bits(4)?;
                    if cursor + 2 > cfg.channels {
                        return Err(corrupt("invalid_bitstream", "too many channel elements (CPE)"));
                    }
                    let common = br.bit()?;
                    if common != 0 {
                        let info = parse_ics_info(&mut br, &cfg)?;
                        let ms_mask = br.bits(2)? as u8;
                        let groups = info.group_lengths.len();
                        let mut ms_used: Vec<Vec<bool>> = vec![vec![false; info.max_sfb]; groups];
                        if ms_mask == 1 {
                            for g in 0..groups {
                                for sfb in 0..info.max_sfb {
                                    ms_used[g][sfb] = br.bit()? != 0;
                                }
                            }
                        }
                        let (rleft, rright) = rngs.split_at_mut(cursor + 1);
                        let rng_l = &mut rleft[cursor];
                        let rng_r = &mut rright[0];
                        let mut ics0 = decode_ics(&mut br, &cfg, Some(info.clone()), &tables, rng_l)?;
                        let mut ics1 = decode_ics(&mut br, &cfg, Some(info), &tables, rng_r)?;
                        apply_ms_intensity(&mut ics0, &mut ics1, ms_mask, &ms_used);
                        apply_tns(&mut ics0, cfg.sf_index);
                        apply_tns(&mut ics1, cfg.sf_index);
                        let pcm0 = filterbank(&ics0, &mut states[cursor]);
                        let pcm1 = filterbank(&ics1, &mut states[cursor + 1]);
                        outputs[cursor].extend_from_slice(&pcm0);
                        outputs[cursor + 1].extend_from_slice(&pcm1);
                    } else {
                        let (rleft, rright) = rngs.split_at_mut(cursor + 1);
                        let rng_l = &mut rleft[cursor];
                        let rng_r = &mut rright[0];
                        let mut ics0 = decode_ics(&mut br, &cfg, None, &tables, rng_l)?;
                        let mut ics1 = decode_ics(&mut br, &cfg, None, &tables, rng_r)?;
                        apply_tns(&mut ics0, cfg.sf_index);
                        apply_tns(&mut ics1, cfg.sf_index);
                        let pcm0 = filterbank(&ics0, &mut states[cursor]);
                        let pcm1 = filterbank(&ics1, &mut states[cursor + 1]);
                        outputs[cursor].extend_from_slice(&pcm0);
                        outputs[cursor + 1].extend_from_slice(&pcm1);
                    }
                    cursor += 2;
                }
                2 => {
                    return Err(unsupported(
                        "unsupported_element",
                        "CCE (coupling channel element) is not supported",
                    ));
                }
                3 => {
                    return Err(unsupported(
                        "unsupported_element",
                        "LFE channel element is not supported",
                    ));
                }
                5 => {
                    return Err(unsupported(
                        "unsupported_element",
                        "PCE (program config element) is not supported",
                    ));
                }
                4 => {
                    skip_data_stream_element(&mut br)?;
                }
                6 => {
                    handle_fill_element(&mut br)?;
                }
                _ => {
                    return Err(corrupt("invalid_bitstream", "unknown syntactic element id"));
                }
            }
        }

        if cursor != cfg.channels {
            return Err(corrupt("invalid_bitstream", "channel count mismatch"));
        }
        frames_decoded += 1;
    }

    let skip: usize = if track.elst_media_time > 0 {
        let ts = track.timescale.max(1) as u64;
        ((track.elst_media_time as u64) * (cfg.sample_rate as u64) / ts) as usize
    } else {
        0
    };

    for ch in outputs.iter_mut() {
        let n = skip.min(ch.len());
        ch.drain(0..n);
    }

    Ok(DecodedTrack {
        sample_rate: cfg.sample_rate,
        channels: cfg.channels,
        pcm: outputs,
        frames_decoded,
        priming_skipped: skip,
    })
}
}


// ===================== Keyframes / chapters derivation =====================

pub struct KfTrackOk {
    pub stream_index: usize,
    pub times: Vec<f64>,
}

pub enum KfTrack {
    Ok(KfTrackOk),
    Unavailable {
        stream_index: usize,
        code: String,
        message: String,
    },
}

pub struct ChapterEntry {
    pub index: usize,
    pub start: f64,
    pub end: Option<f64>,
    pub title: String,
}

pub enum ChaptersResult {
    Ok(Vec<ChapterEntry>),
    Unavailable { code: String, message: String },
}

fn read_u32(data: &[u8], pos: usize) -> Option<u32> {
    let end = pos.checked_add(4)?;
    data.get(pos..end).map(|s| {
        let arr: [u8; 4] = s.try_into().unwrap();
        u32::from_be_bytes(arr)
    })
}

fn read_u64(data: &[u8], pos: usize) -> Option<u64> {
    let end = pos.checked_add(8)?;
    data.get(pos..end).map(|s| {
        let arr: [u8; 8] = s.try_into().unwrap();
        u64::from_be_bytes(arr)
    })
}

fn parse_boxes(data: &[u8], start: usize, end: usize) -> Vec<(String, usize, usize)> {
    let mut result = Vec::new();
    let mut pos = start;
    loop {
        if end.saturating_sub(pos) < 8 {
            break;
        }
        let size32 = match read_u32(data, pos) {
            Some(v) => v as u64,
            None => break,
        };
        let type_bytes = match data.get(pos + 4..pos + 8) {
            Some(s) => s,
            None => break,
        };
        let typ = String::from_utf8_lossy(type_bytes).to_string();
        let (header_size, box_size): (u64, u64) = if size32 == 1 {
            if end.saturating_sub(pos) < 16 {
                break;
            }
            let largesize = match read_u64(data, pos + 8) {
                Some(v) => v,
                None => break,
            };
            (16, largesize)
        } else if size32 == 0 {
            (8, (end - pos) as u64)
        } else {
            (8, size32)
        };
        if box_size < header_size {
            break;
        }
        let box_end_u64 = pos as u64 + box_size;
        if box_end_u64 > end as u64 {
            break;
        }
        let box_end = box_end_u64 as usize;
        let content_start = pos + header_size as usize;
        if content_start > box_end {
            break;
        }
        result.push((typ, content_start, box_end));
        pos = box_end;
    }
    result
}

fn find_box(data: &[u8], start: usize, end: usize, name: &str) -> Option<(usize, usize)> {
    for (t, cs, ce) in parse_boxes(data, start, end) {
        if t == name {
            return Some((cs, ce));
        }
    }
    None
}

fn find_all_boxes(data: &[u8], start: usize, end: usize, name: &str) -> Vec<(usize, usize)> {
    parse_boxes(data, start, end)
        .into_iter()
        .filter(|(t, _, _)| t == name)
        .map(|(_, cs, ce)| (cs, ce))
        .collect()
}

fn compute_sync_times(entries: &[(u32, u32)], sync_set: &[u64], timescale: u32) -> Vec<f64> {
    let mut times = Vec::with_capacity(sync_set.len());
    let mut sync_iter = sync_set.iter().peekable();
    let mut sample_no: u64 = 0;
    let mut position: u64 = 0;
    'outer: for &(count, delta) in entries {
        for _ in 0..count {
            sample_no += 1;
            if let Some(&&target) = sync_iter.peek() {
                if target == sample_no {
                    times.push(position as f64 / timescale as f64);
                    sync_iter.next();
                }
            } else {
                break 'outer;
            }
            position += delta as u64;
        }
    }
    times
}

pub fn derive_keyframes(data: &[u8], streams: &[probe_impl::Stream]) -> Vec<KfTrack> {
    let _ = streams;
    let mut out = Vec::new();
    let moov = match find_box(data, 0, data.len(), "moov") {
        Some(r) => r,
        None => return out,
    };
    let traks = find_all_boxes(data, moov.0, moov.1, "trak");
    let mut reported = 0usize;
    for (ts, te) in traks {
        let mdia = match find_box(data, ts, te, "mdia") {
            Some(r) => r,
            None => continue,
        };
        let mdhd = find_box(data, mdia.0, mdia.1, "mdhd");
        let hdlr = find_box(data, mdia.0, mdia.1, "hdlr");
        let minf = find_box(data, mdia.0, mdia.1, "minf");
        let (mdhd, hdlr, minf) = match (mdhd, hdlr, minf) {
            (Some(a), Some(b), Some(c)) => (a, b, c),
            _ => continue,
        };
        let stbl = match find_box(data, minf.0, minf.1, "stbl") {
            Some(r) => r,
            None => continue,
        };

        let stream_index = reported;
        reported += 1;

        let hdlr_content = &data[hdlr.0..hdlr.1];
        let is_video = hdlr_content.len() >= 12 && &hdlr_content[8..12] == b"vide";
        if !is_video {
            continue;
        }

        let mdhd_content = &data[mdhd.0..mdhd.1];
        if mdhd_content.is_empty() {
            out.push(KfTrack::Unavailable {
                stream_index,
                code: "truncated".to_string(),
                message: "mdhd box is truncated".to_string(),
            });
            continue;
        }
        let version = mdhd_content[0];
        let timescale_opt = if version == 1 {
            read_u32(mdhd_content, 20)
        } else {
            read_u32(mdhd_content, 12)
        };
        let timescale = match timescale_opt {
            Some(v) => v,
            None => {
                out.push(KfTrack::Unavailable {
                    stream_index,
                    code: "truncated".to_string(),
                    message: "mdhd box is truncated".to_string(),
                });
                continue;
            }
        };
        if timescale == 0 {
            out.push(KfTrack::Unavailable {
                stream_index,
                code: "invalid_header".to_string(),
                message: "track timescale is zero".to_string(),
            });
            continue;
        }

        let stts = match find_box(data, stbl.0, stbl.1, "stts") {
            Some(r) => r,
            None => {
                out.push(KfTrack::Unavailable {
                    stream_index,
                    code: "missing_required_box".to_string(),
                    message: "stts box not found in track".to_string(),
                });
                continue;
            }
        };
        let stts_content = &data[stts.0..stts.1];
        if stts_content.len() < 8 {
            out.push(KfTrack::Unavailable {
                stream_index,
                code: "truncated".to_string(),
                message: "stts entries exceed box bounds".to_string(),
            });
            continue;
        }
        let entry_count = read_u32(stts_content, 4).unwrap_or(0) as u64;
        let need = 8u64 + entry_count * 8;
        if need > stts_content.len() as u64 {
            out.push(KfTrack::Unavailable {
                stream_index,
                code: "truncated".to_string(),
                message: "stts entries exceed box bounds".to_string(),
            });
            continue;
        }
        let mut entries: Vec<(u32, u32)> = Vec::with_capacity(entry_count as usize);
        for i in 0..entry_count {
            let off = 8 + (i as usize) * 8;
            let sc = read_u32(stts_content, off).unwrap_or(0);
            let sd = read_u32(stts_content, off + 4).unwrap_or(0);
            entries.push((sc, sd));
        }
        let total_samples: u64 = entries.iter().map(|(sc, _)| *sc as u64).sum();

        let stss = find_box(data, stbl.0, stbl.1, "stss");
        let sync_set: Vec<u64> = match stss {
            Some((ss, se)) => {
                let content = &data[ss..se];
                if content.len() < 8 {
                    out.push(KfTrack::Unavailable {
                        stream_index,
                        code: "truncated".to_string(),
                        message: "stss entries exceed box bounds".to_string(),
                    });
                    continue;
                }
                let ec = read_u32(content, 4).unwrap_or(0) as u64;
                let need2 = 8u64 + ec * 4;
                if need2 > content.len() as u64 {
                    out.push(KfTrack::Unavailable {
                        stream_index,
                        code: "truncated".to_string(),
                        message: "stss entries exceed box bounds".to_string(),
                    });
                    continue;
                }
                let mut v = Vec::with_capacity(ec as usize);
                for i in 0..ec {
                    let off = 8 + (i as usize) * 4;
                    let n = read_u32(content, off).unwrap_or(0) as u64;
                    if n >= 1 && n <= total_samples {
                        v.push(n);
                    }
                }
                v.sort_unstable();
                v.dedup();
                v
            }
            None => (1..=total_samples).collect(),
        };

        let times = compute_sync_times(&entries, &sync_set, timescale);
        out.push(KfTrack::Ok(KfTrackOk {
            stream_index,
            times,
        }));
    }
    out
}

fn collect_path(data: &[u8], start: usize, end: usize, path: &[&str]) -> Vec<(String, usize, usize)> {
    if path.is_empty() {
        return vec![(String::new(), start, end)];
    }
    let mut result = Vec::new();
    for (t, cs, ce) in parse_boxes(data, start, end) {
        if t == path[0] {
            if path.len() == 1 {
                result.push((t, cs, ce));
            } else {
                result.extend(collect_path(data, cs, ce, &path[1..]));
            }
        }
    }
    result
}

pub fn derive_keyframes_rescan(data: &[u8], streams: &[probe_impl::Stream]) -> Vec<KfTrack> {
    let _ = streams;
    let mut out = Vec::new();
    let moov = match collect_path(data, 0, data.len(), &["moov"]).into_iter().next() {
        Some((_, s, e)) => (s, e),
        None => return out,
    };
    let traks = collect_path(data, moov.0, moov.1, &["trak"]);
    let mut reported = 0usize;
    for (_, ts, te) in traks {
        let mdia = match collect_path(data, ts, te, &["mdia"]).into_iter().next() {
            Some((_, s, e)) => (s, e),
            None => continue,
        };
        let mdhd = collect_path(data, mdia.0, mdia.1, &["mdhd"]).into_iter().next().map(|(_, s, e)| (s, e));
        let hdlr = collect_path(data, mdia.0, mdia.1, &["hdlr"]).into_iter().next().map(|(_, s, e)| (s, e));
        let minf = collect_path(data, mdia.0, mdia.1, &["minf"]).into_iter().next().map(|(_, s, e)| (s, e));
        let (mdhd, hdlr, minf) = match (mdhd, hdlr, minf) {
            (Some(a), Some(b), Some(c)) => (a, b, c),
            _ => continue,
        };
        let stbl = match collect_path(data, minf.0, minf.1, &["stbl"]).into_iter().next() {
            Some((_, s, e)) => (s, e),
            None => continue,
        };

        let stream_index = reported;
        reported += 1;

        let hdlr_content = &data[hdlr.0..hdlr.1];
        if hdlr_content.len() < 12 || &hdlr_content[8..12] != b"vide" {
            continue;
        }

        let mdhd_content = &data[mdhd.0..mdhd.1];
        if mdhd_content.is_empty() {
            out.push(KfTrack::Unavailable {
                stream_index,
                code: "truncated".to_string(),
                message: "mdhd box is truncated".to_string(),
            });
            continue;
        }
        let version = mdhd_content[0];
        let timescale = if version == 1 {
            read_u32(mdhd_content, 20)
        } else {
            read_u32(mdhd_content, 12)
        };
        let timescale = match timescale {
            Some(v) => v,
            None => {
                out.push(KfTrack::Unavailable {
                    stream_index,
                    code: "truncated".to_string(),
                    message: "mdhd box is truncated".to_string(),
                });
                continue;
            }
        };
        if timescale == 0 {
            out.push(KfTrack::Unavailable {
                stream_index,
                code: "invalid_header".to_string(),
                message: "track timescale is zero".to_string(),
            });
            continue;
        }

        let stts = match collect_path(data, stbl.0, stbl.1, &["stts"]).into_iter().next() {
            Some((_, s, e)) => (s, e),
            None => {
                out.push(KfTrack::Unavailable {
                    stream_index,
                    code: "missing_required_box".to_string(),
                    message: "stts box not found in track".to_string(),
                });
                continue;
            }
        };
        let stts_content = &data[stts.0..stts.1];
        if stts_content.len() < 8 {
            out.push(KfTrack::Unavailable {
                stream_index,
                code: "truncated".to_string(),
                message: "stts entries exceed box bounds".to_string(),
            });
            continue;
        }
        let entry_count = read_u32(stts_content, 4).unwrap_or(0) as u64;
        if 8u64 + entry_count * 8 > stts_content.len() as u64 {
            out.push(KfTrack::Unavailable {
                stream_index,
                code: "truncated".to_string(),
                message: "stts entries exceed box bounds".to_string(),
            });
            continue;
        }

        let mut positions: Vec<u64> = Vec::new();
        let mut pos: u64 = 0;
        for i in 0..entry_count {
            let off = 8 + (i as usize) * 8;
            let sc = read_u32(stts_content, off).unwrap_or(0) as u64;
            let sd = read_u32(stts_content, off + 4).unwrap_or(0) as u64;
            for _ in 0..sc {
                positions.push(pos);
                pos += sd;
            }
        }
        let total_samples = positions.len() as u64;

        let stss = collect_path(data, stbl.0, stbl.1, &["stss"]).into_iter().next().map(|(_, s, e)| (s, e));
        let sync_numbers: Vec<u64> = match stss {
            Some((ss, se)) => {
                let content = &data[ss..se];
                if content.len() < 8 {
                    out.push(KfTrack::Unavailable {
                        stream_index,
                        code: "truncated".to_string(),
                        message: "stss entries exceed box bounds".to_string(),
                    });
                    continue;
                }
                let ec = read_u32(content, 4).unwrap_or(0) as u64;
                if 8u64 + ec * 4 > content.len() as u64 {
                    out.push(KfTrack::Unavailable {
                        stream_index,
                        code: "truncated".to_string(),
                        message: "stss entries exceed box bounds".to_string(),
                    });
                    continue;
                }
                let mut v = Vec::new();
                for i in 0..ec {
                    let off = 8 + (i as usize) * 4;
                    let n = read_u32(content, off).unwrap_or(0) as u64;
                    if n >= 1 && n <= total_samples {
                        v.push(n);
                    }
                }
                v.sort_unstable();
                v.dedup();
                v
            }
            None => (1..=total_samples).collect(),
        };

        let times: Vec<f64> = sync_numbers
            .iter()
            .map(|&n| {
                let idx = (n - 1) as usize;
                positions[idx] as f64 / timescale as f64
            })
            .collect();

        out.push(KfTrack::Ok(KfTrackOk {
            stream_index,
            times,
        }));
    }
    out
}


fn find_box_slice<'a>(buf: &'a [u8], fourcc: &[u8; 4]) -> Option<&'a [u8]> {
    let mut pos: usize = 0;
    while pos + 8 <= buf.len() {
        let size32 = u32::from_be_bytes(buf[pos..pos + 4].try_into().unwrap()) as u64;
        let typ = &buf[pos + 4..pos + 8];
        let (header_len, box_size): (usize, u64) = if size32 == 1 {
            if pos + 16 > buf.len() {
                break;
            }
            let largesize = u64::from_be_bytes(buf[pos + 8..pos + 16].try_into().unwrap());
            (16, largesize)
        } else if size32 == 0 {
            (8, (buf.len() - pos) as u64)
        } else {
            (8, size32)
        };
        if box_size < header_len as u64 {
            break;
        }
        let box_end_u64 = pos as u64 + box_size;
        if box_end_u64 > buf.len() as u64 {
            break;
        }
        let content_start = pos + header_len;
        let content_end = box_end_u64 as usize;
        if typ == fourcc {
            return Some(&buf[content_start..content_end]);
        }
        pos = content_end;
    }
    None
}

pub fn derive_chapters(data: &[u8], format_duration: Option<f64>) -> ChaptersResult {
    let moov = match find_box_slice(data, b"moov") {
        Some(m) => m,
        None => return ChaptersResult::Ok(vec![]),
    };

    let chpl = find_box_slice(moov, b"chpl").or_else(|| find_box_slice(moov, b"udta").and_then(|u| find_box_slice(u, b"chpl")));
    let chpl = match chpl {
        Some(c) => c,
        None => return ChaptersResult::Ok(vec![]),
    };

    if chpl.is_empty() {
        return ChaptersResult::Ok(vec![]);
    }
    let version = chpl[0];
    if version != 1 {
        return ChaptersResult::Ok(vec![]);
    }
    if chpl.len() < 9 {
        return ChaptersResult::Unavailable {
            code: "truncated".to_string(),
            message: "chpl box is truncated".to_string(),
        };
    }

    let count = chpl[8] as usize;
    let mut offset: usize = 9;
    let mut raw: Vec<(f64, String)> = Vec::with_capacity(count);

    for _ in 0..count {
        if offset + 9 > chpl.len() {
            return ChaptersResult::Unavailable {
                code: "truncated".to_string(),
                message: "chapter entries exceed chpl box bounds".to_string(),
            };
        }
        let ts = u64::from_be_bytes(chpl[offset..offset + 8].try_into().unwrap());
        let title_len = chpl[offset + 8] as usize;
        offset += 9;
        if offset + title_len > chpl.len() {
            return ChaptersResult::Unavailable {
                code: "truncated".to_string(),
                message: "chapter entries exceed chpl box bounds".to_string(),
            };
        }
        let title = String::from_utf8_lossy(&chpl[offset..offset + title_len]).into_owned();
        offset += title_len;
        raw.push((ts as f64 / 10_000_000.0, title));
    }

    let n = raw.len();
    let mut entries = Vec::with_capacity(n);
    for (i, (start, title)) in raw.into_iter().enumerate() {
        let end = if i + 1 < n {
            None
        } else {
            format_duration
        };
        entries.push(ChapterEntry {
            index: i,
            start,
            end,
            title,
        });
    }
    // fix up end values using next start since we consumed raw via into_iter
    for i in 0..entries.len().saturating_sub(1) {
        let next_start = entries[i + 1].start;
        entries[i].end = Some(next_start);
    }

    ChaptersResult::Ok(entries)
}

// ===================== Report model & rendering =====================
pub struct Seg { pub start: u64, pub end: u64, pub peak: Option<f64> }
pub struct SilenceData {
    pub stream_index: usize, pub sample_rate: u32, pub channels: usize, pub samples: u64,
    pub segments: Vec<Seg>,
}
pub struct LoudnessData { pub stream_index: usize, pub measurement: Measurement }
pub enum Section<T> { Ok(T), Unavailable { code: String, message: String } }
pub struct ReportData {
    pub path: String,
    pub streams: Vec<probe_impl::Stream>,
    pub format: probe_impl::FormatInfo,
    pub keyframes: Vec<KfTrack>,
    pub chapters: ChaptersResult,
    pub silence: Section<SilenceData>,
    pub loudness: Section<LoudnessData>,
    pub checks: Vec<CheckResult>,
}

const THRESHOLD_DB: f64 = -60.0;
const MIN_DURATION: f64 = 2.0;
const SCENES_CODE: &str = "decode_required";
const SCENES_MESSAGE: &str =
    "scene detection requires the video decode foundation, which is not part of analyze v1";

fn threshold_amplitude() -> f64 {
    10f64.powf(THRESHOLD_DB / 20.0)
}

fn min_samples(sample_rate: u32) -> u64 {
    let v = (MIN_DURATION * sample_rate as f64).ceil();
    if v >= u64::MAX as f64 { u64::MAX } else { v as u64 }
}

fn silence_summary(d: &SilenceData) -> (usize, u64, f64, f64) {
    let segment_count = d.segments.len();
    let total: u64 = d.segments.iter().map(|s| s.end - s.start).sum();
    let total_duration = if d.sample_rate == 0 { 0.0 } else { total as f64 / d.sample_rate as f64 };
    let ratio = if d.samples == 0 { 0.0 } else { total as f64 / d.samples as f64 };
    (segment_count, total, total_duration, ratio)
}

// ---------------- JSON ----------------

fn stream_json_lines(s: &probe_impl::Stream, indent: usize) -> String {
    let fields = probe_impl::stream_fields(s);
    let present: Vec<(&str, String)> = fields
        .into_iter()
        .filter_map(|(k, v)| v.map(|fv| (k, probe_impl::fieldval_json(&fv))))
        .collect();
    let brace_indent = " ".repeat(indent);
    let field_indent = " ".repeat(indent + 2);
    let mut out = String::new();
    out.push_str(&brace_indent);
    out.push_str("{\n");
    for (i, (k, v)) in present.iter().enumerate() {
        out.push_str(&field_indent);
        out.push_str(&format!("\"{}\": {}", k, v));
        if i + 1 < present.len() { out.push(','); }
        out.push('\n');
    }
    out.push_str(&brace_indent);
    out.push('}');
    out
}

fn kf_track_inline(t: &KfTrack) -> String {
    match t {
        KfTrack::Ok(o) => {
            let times: Vec<String> = o.times.iter().map(|x| fmt_duration(*x)).collect();
            format!(
                "{{ \"stream_index\": {}, \"count\": {}, \"times\": [{}] }}",
                o.stream_index,
                o.times.len(),
                times.join(", ")
            )
        }
        KfTrack::Unavailable { stream_index, code, message } => {
            format!(
                "{{ \"stream_index\": {}, \"status\": \"unavailable\", \"code\": \"{}\", \"message\": \"{}\" }}",
                stream_index,
                json_escape(code),
                json_escape(message)
            )
        }
    }
}

fn render_keyframes_json(tracks: &[KfTrack]) -> String {
    if tracks.is_empty() {
        "  \"keyframes\": { \"status\": \"ok\", \"tracks\": [] },\n".to_string()
    } else {
        let mut s = String::new();
        s.push_str("  \"keyframes\": {\n");
        s.push_str("    \"status\": \"ok\",\n");
        s.push_str("    \"tracks\": [\n");
        for (i, t) in tracks.iter().enumerate() {
            s.push_str("      ");
            s.push_str(&kf_track_inline(t));
            if i + 1 < tracks.len() { s.push(','); }
            s.push('\n');
        }
        s.push_str("    ]\n");
        s.push_str("  },\n");
        s
    }
}

fn render_chapters_json(c: &ChaptersResult) -> String {
    match c {
        ChaptersResult::Unavailable { code, message } => format!(
            "  \"chapters\": {{ \"status\": \"unavailable\", \"code\": \"{}\", \"message\": \"{}\" }},\n",
            json_escape(code),
            json_escape(message)
        ),
        ChaptersResult::Ok(chapters) => {
            if chapters.is_empty() {
                "  \"chapters\": { \"status\": \"ok\", \"chapters\": [] },\n".to_string()
            } else {
                let mut s = String::new();
                s.push_str("  \"chapters\": {\n");
                s.push_str("    \"status\": \"ok\",\n");
                s.push_str("    \"chapters\": [\n");
                for (i, ch) in chapters.iter().enumerate() {
                    let mut line = format!(
                        "{{ \"index\": {}, \"start\": {}",
                        ch.index,
                        fmt_duration(ch.start)
                    );
                    if let Some(e) = ch.end {
                        line.push_str(&format!(", \"end\": {}", fmt_duration(e)));
                    }
                    line.push_str(&format!(", \"title\": \"{}\" }}", json_escape(&ch.title)));
                    s.push_str("      ");
                    s.push_str(&line);
                    if i + 1 < chapters.len() { s.push(','); }
                    s.push('\n');
                }
                s.push_str("    ]\n");
                s.push_str("  },\n");
                s
            }
        }
    }
}

fn render_silence_json(sec: &Section<SilenceData>) -> String {
    match sec {
        Section::Unavailable { code, message } => format!(
            "  \"silence\": {{ \"status\": \"unavailable\", \"code\": \"{}\", \"message\": \"{}\" }},\n",
            json_escape(code),
            json_escape(message)
        ),
        Section::Ok(d) => {
            let ms = min_samples(d.sample_rate);
            let (seg_count, total, total_dur, ratio) = silence_summary(d);
            let mut s = String::new();
            s.push_str("  \"silence\": {\n");
            s.push_str("    \"status\": \"ok\",\n");
            s.push_str(&format!("    \"stream_index\": {},\n", d.stream_index));
            s.push_str(&format!("    \"sample_rate\": {},\n", d.sample_rate));
            s.push_str(&format!("    \"channels\": {},\n", d.channels));
            s.push_str(&format!("    \"samples\": {},\n", d.samples));
            s.push_str(&format!(
                "    \"parameters\": {{ \"threshold_db\": {}, \"threshold_amplitude\": {:.6}, \"min_duration\": {}, \"min_samples\": {} }},\n",
                fmt_num2(THRESHOLD_DB),
                threshold_amplitude(),
                fmt_num2(MIN_DURATION),
                ms
            ));
            if d.segments.is_empty() {
                s.push_str("    \"segments\": [],\n");
            } else {
                s.push_str("    \"segments\": [\n");
                for (i, seg) in d.segments.iter().enumerate() {
                    let start_t = seg.start as f64 / d.sample_rate as f64;
                    let end_t = seg.end as f64 / d.sample_rate as f64;
                    let dur_t = (seg.end - seg.start) as f64 / d.sample_rate as f64;
                    let line = format!(
                        "{{ \"start_sample\": {}, \"end_sample\": {}, \"start\": {}, \"end\": {}, \"duration\": {}, \"peak_dbfs\": {} }}",
                        seg.start,
                        seg.end,
                        fmt_duration(start_t),
                        fmt_duration(end_t),
                        fmt_duration(dur_t),
                        opt_num2_json(seg.peak)
                    );
                    s.push_str("      ");
                    s.push_str(&line);
                    if i + 1 < d.segments.len() { s.push(','); }
                    s.push('\n');
                }
                s.push_str("    ],\n");
            }
            s.push_str(&format!(
                "    \"summary\": {{ \"segment_count\": {}, \"total_silent_samples\": {}, \"total_silent_duration\": {}, \"silent_ratio\": {} }}\n",
                seg_count,
                total,
                fmt_duration(total_dur),
                fmt_duration(ratio)
            ));
            s.push_str("  },\n");
            s
        }
    }
}



fn render_loudness_json(sec: &Section<LoudnessData>) -> String {
    match sec {
        Section::Unavailable { code, message } => format!(
            "  \"loudness\": {{ \"status\": \"unavailable\", \"code\": \"{}\", \"message\": \"{}\" }},\n",
            json_escape(code),
            json_escape(message)
        ),
        Section::Ok(data) => {
            let m = &data.measurement;
            let mut s = format!(
                "  \"loudness\": {{\n    \"status\": \"ok\",\n    \"stream_index\": {},\n    \"measurement\": {{ \"integrated_lufs\": {}, \"true_peak_dbtp\": {}, \"sample_peak_dbfs\": {}, \"lra_lu\": {}, \"momentary_max_lufs\": {}, \"shortterm_max_lufs\": {}",
                data.stream_index,
                opt_num2_json(m.integrated_lufs),
                opt_num2_json(m.true_peak_dbtp),
                opt_num2_json(m.sample_peak_dbfs),
                opt_num1_json(m.lra_lu),
                opt_num2_json(m.momentary_max_lufs),
                opt_num2_json(m.shortterm_max_lufs)
            );
            if let Some(note) = &m.note {
                s.push_str(&format!(", \"note\": \"{}\"", json_escape(note)));
            }
            s.push_str(" }\n  },\n");
            s
        }
    }
}

fn render_json(d: &ReportData) -> String {
    let mut out = String::new();
    out.push_str("{\n");
    out.push_str(&format!("  \"input\": {{ \"path\": \"{}\" }},\n", json_escape(&d.path)));
    out.push_str("  \"info\": {\n");

    if d.streams.is_empty() {
        out.push_str("    \"streams\": [],\n");
    } else {
        out.push_str("    \"streams\": [\n");
        let n = d.streams.len();
        for (i, stream) in d.streams.iter().enumerate() {
            out.push_str("      {\n");
            let fields: Vec<(&'static str, Option<probe_impl::FieldVal>)> = probe_impl::stream_fields(stream);
            let present: Vec<(&'static str, probe_impl::FieldVal)> = fields
                .into_iter()
                .filter_map(|(k, v)| v.map(|v| (k, v)))
                .collect();
            let m = present.len();
            for (j, (k, v)) in present.into_iter().enumerate() {
                out.push_str(&format!("        \"{}\": {}", k, probe_impl::fieldval_json(&v)));
                if j + 1 < m {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str("      }");
            if i + 1 < n {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str("    ],\n");
    }

    out.push_str("    \"format\": {\n");
    {
        let fields = probe_impl::format_fields(&d.format);
        let present: Vec<(&'static str, probe_impl::FieldVal)> = fields
            .into_iter()
            .filter_map(|(k, v)| v.map(|v| (k, v)))
            .collect();
        let m = present.len();
        for (j, (k, v)) in present.into_iter().enumerate() {
            out.push_str(&format!("      \"{}\": {}", k, probe_impl::fieldval_json(&v)));
            if j + 1 < m {
                out.push(',');
            }
            out.push('\n');
        }
    }
    out.push_str("    }\n");
    out.push_str("  },\n");

    out.push_str(&render_keyframes_json(&d.keyframes));
    out.push_str(&render_chapters_json(&d.chapters));
    out.push_str(&render_silence_json(&d.silence));
    out.push_str(&render_loudness_json(&d.loudness));

    out.push_str("  \"scenes\": { \"status\": \"unavailable\", \"code\": \"decode_required\", \"message\": \"scene detection requires the video decode foundation, which is not part of analyze v1\" },\n");
    out.push_str("  \"verified\": true,\n");

    if d.checks.is_empty() {
        out.push_str("  \"checks\": []\n");
    } else {
        out.push_str("  \"checks\": [\n");
        let n = d.checks.len();
        for (i, c) in d.checks.iter().enumerate() {
            out.push_str(&format!(
                "    {{ \"name\": \"{}\", \"expected\": \"{}\", \"actual\": \"{}\", \"ok\": {} }}",
                json_escape(&c.name),
                json_escape(&c.expected),
                json_escape(&c.actual),
                c.ok
            ));
            if i + 1 < n {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str("  ]\n");
    }

    out.push('}');
    out
}

pub fn render_report(d: &ReportData, format: &str) -> String {
    match format {
        "xml" => render_xml(d),
        "csv" => render_csv(d),
        _ => render_json(d),
    }
}

fn render_xml(d: &ReportData) -> String {
    let mut s = String::new();
    s.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    s.push_str("<analyze verified=\"true\">\n");
    s.push_str(&format!("  <input path=\"{}\"/>\n", xml_escape(&d.path)));
    s.push_str("  <info>\n");
    if d.streams.is_empty() {
        s.push_str("    <streams/>\n");
    } else {
        s.push_str("    <streams>\n");
        for st in &d.streams {
            let mut line = String::from("      <stream");
            for (name, val) in probe_impl::stream_fields(st).into_iter().filter_map(|(k, v)| v.map(|v| (k, v))) {
                line.push_str(&format!(" {}=\"{}\"", name, xml_escape(&probe_impl::fieldval_plain(&val))));
            }
            line.push_str("/>\n");
            s.push_str(&line);
        }
        s.push_str("    </streams>\n");
    }
    {
        let mut line = String::from("    <format");
        for (name, val) in probe_impl::format_fields(&d.format).into_iter().filter_map(|(k, v)| v.map(|v| (k, v))) {
            line.push_str(&format!(" {}=\"{}\"", name, xml_escape(&probe_impl::fieldval_plain(&val))));
        }
        line.push_str("/>\n");
        s.push_str(&line);
    }
    s.push_str("  </info>\n");

    if d.keyframes.is_empty() {
        s.push_str("  <keyframes status=\"ok\"/>\n");
    } else {
        s.push_str("  <keyframes status=\"ok\">\n");
        for t in &d.keyframes {
            match t {
                KfTrack::Ok(ok) => {
                    s.push_str(&format!("    <track stream_index=\"{}\" count=\"{}\">\n", ok.stream_index, ok.times.len()));
                    for time in &ok.times {
                        s.push_str(&format!("      <time>{}</time>\n", fmt_duration(*time)));
                    }
                    s.push_str("    </track>\n");
                }
                KfTrack::Unavailable { stream_index, code, message } => {
                    s.push_str(&format!(
                        "    <track stream_index=\"{}\" status=\"unavailable\" code=\"{}\" message=\"{}\"/>\n",
                        stream_index, xml_escape(code), xml_escape(message)
                    ));
                }
            }
        }
        s.push_str("  </keyframes>\n");
    }

    match &d.chapters {
        ChaptersResult::Unavailable { code, message } => {
            s.push_str(&format!(
                "  <chapters status=\"unavailable\" code=\"{}\" message=\"{}\"/>\n",
                xml_escape(code), xml_escape(message)
            ));
        }
        ChaptersResult::Ok(entries) => {
            if entries.is_empty() {
                s.push_str("  <chapters status=\"ok\"/>\n");
            } else {
                s.push_str("  <chapters status=\"ok\">\n");
                for c in entries {
                    let mut line = format!("    <chapter index=\"{}\" start=\"{}\"", c.index, fmt_duration(c.start));
                    if let Some(e) = c.end {
                        line.push_str(&format!(" end=\"{}\"", fmt_duration(e)));
                    }
                    line.push_str(&format!(" title=\"{}\"/>\n", xml_escape(&c.title)));
                    s.push_str(&line);
                }
                s.push_str("  </chapters>\n");
            }
        }
    }

    match &d.silence {
        Section::Unavailable { code, message } => {
            s.push_str(&format!(
                "  <silence status=\"unavailable\" code=\"{}\" message=\"{}\"/>\n",
                xml_escape(code), xml_escape(message)
            ));
        }
        Section::Ok(sd) => {
            s.push_str(&format!(
                "  <silence status=\"ok\" stream_index=\"{}\" sample_rate=\"{}\" channels=\"{}\" samples=\"{}\">\n",
                sd.stream_index, sd.sample_rate, sd.channels, sd.samples
            ));
            s.push_str(&format!(
                "    <parameters threshold_db=\"{}\" threshold_amplitude=\"{:.6}\" min_duration=\"{}\" min_samples=\"{}\"/>\n",
                fmt_num2(THRESHOLD_DB), threshold_amplitude(), fmt_num2(MIN_DURATION), min_samples(sd.sample_rate)
            ));
            if sd.segments.is_empty() {
                s.push_str("    <segments/>\n");
            } else {
                s.push_str("    <segments>\n");
                for seg in &sd.segments {
                    let start = if sd.sample_rate == 0 { 0.0 } else { seg.start as f64 / sd.sample_rate as f64 };
                    let end = if sd.sample_rate == 0 { 0.0 } else { seg.end as f64 / sd.sample_rate as f64 };
                    let dur = if sd.sample_rate == 0 { 0.0 } else { (seg.end - seg.start) as f64 / sd.sample_rate as f64 };
                    let mut line = format!(
                        "      <segment start_sample=\"{}\" end_sample=\"{}\" start=\"{}\" end=\"{}\" duration=\"{}\"",
                        seg.start, seg.end, fmt_duration(start), fmt_duration(end), fmt_duration(dur)
                    );
                    if let Some(p) = seg.peak {
                        line.push_str(&format!(" peak_dbfs=\"{}\"", fmt_num2(p)));
                    }
                    line.push_str("/>\n");
                    s.push_str(&line);
                }
                s.push_str("    </segments>\n");
            }
            let (seg_count, total_samples, total_dur, ratio) = silence_summary(sd);
            s.push_str(&format!(
                "    <summary segment_count=\"{}\" total_silent_samples=\"{}\" total_silent_duration=\"{}\" silent_ratio=\"{}\"/>\n",
                seg_count, total_samples, fmt_duration(total_dur), fmt_duration(ratio)
            ));
            s.push_str("  </silence>\n");
        }
    }

    match &d.loudness {
        Section::Unavailable { code, message } => {
            s.push_str(&format!(
                "  <loudness status=\"unavailable\" code=\"{}\" message=\"{}\"/>\n",
                xml_escape(code), xml_escape(message)
            ));
        }
        Section::Ok(ld) => {
            s.push_str(&format!("  <loudness status=\"ok\" stream_index=\"{}\">\n", ld.stream_index));
            let m = &ld.measurement;
            let mut line = String::from("    <measurement");
            line.push_str(&xml_attr_opt_num("integrated_lufs", m.integrated_lufs, false));
            line.push_str(&xml_attr_opt_num("true_peak_dbtp", m.true_peak_dbtp, false));
            line.push_str(&xml_attr_opt_num("sample_peak_dbfs", m.sample_peak_dbfs, false));
            line.push_str(&xml_attr_opt_num("lra_lu", m.lra_lu, true));
            line.push_str(&xml_attr_opt_num("momentary_max_lufs", m.momentary_max_lufs, false));
            line.push_str(&xml_attr_opt_num("shortterm_max_lufs", m.shortterm_max_lufs, false));
            if let Some(n) = &m.note {
                line.push_str(&format!(" note=\"{}\"", xml_escape(n)));
            }
            line.push_str("/>\n");
            s.push_str(&line);
            s.push_str("  </loudness>\n");
        }
    }

    s.push_str("  <scenes status=\"unavailable\" code=\"decode_required\" message=\"scene detection requires the video decode foundation, which is not part of analyze v1\"/>\n");

    if d.checks.is_empty() {
        s.push_str("  <checks/>\n");
    } else {
        s.push_str("  <checks>\n");
        for c in &d.checks {
            s.push_str(&format!(
                "    <check name=\"{}\" expected=\"{}\" actual=\"{}\" ok=\"{}\"/>\n",
                xml_escape(&c.name), xml_escape(&c.expected), xml_escape(&c.actual),
                if c.ok { "true" } else { "false" }
            ));
        }
        s.push_str("  </checks>\n");
    }

    s.push_str("</analyze>");
    s
}

fn render_csv(d: &ReportData) -> String {
    let mut rows: Vec<String> = Vec::new();

    rows.push(format!("input,{}", csv_escape(&d.path)));

    for s in &d.streams {
        let fields = probe_impl::stream_fields(s);
        let mut cols: Vec<String> = vec!["stream".to_string()];
        for (_, v) in fields {
            let val = match v {
                Some(fv) => probe_impl::fieldval_plain(&fv),
                None => String::new(),
            };
            cols.push(csv_escape(&val));
        }
        rows.push(cols.join(","));
    }

    {
        let fields = probe_impl::format_fields(&d.format);
        let mut cols: Vec<String> = vec!["format".to_string()];
        for (_, v) in fields {
            let val = match v {
                Some(fv) => probe_impl::fieldval_plain(&fv),
                None => String::new(),
            };
            cols.push(csv_escape(&val));
        }
        rows.push(cols.join(","));
    }

    for track in &d.keyframes {
        match track {
            KfTrack::Ok(t) => {
                for (i, time) in t.times.iter().enumerate() {
                    rows.push(format!(
                        "keyframe,{},{},{}",
                        t.stream_index,
                        i,
                        fmt_duration(*time)
                    ));
                }
            }
            KfTrack::Unavailable { stream_index, code, message } => {
                rows.push(format!(
                    "unavailable,keyframes[{}],{},{}",
                    stream_index,
                    csv_escape(code),
                    csv_escape(message)
                ));
            }
        }
    }

    match &d.chapters {
        ChaptersResult::Ok(chs) => {
            for c in chs {
                let end_str = match c.end {
                    Some(e) => fmt_duration(e),
                    None => String::new(),
                };
                rows.push(format!(
                    "chapter,{},{},{},{}",
                    c.index,
                    fmt_duration(c.start),
                    end_str,
                    csv_escape(&c.title)
                ));
            }
        }
        ChaptersResult::Unavailable { code, message } => {
            rows.push(format!(
                "unavailable,chapters,{},{}",
                csv_escape(code),
                csv_escape(message)
            ));
        }
    }

    match &d.silence {
        Section::Ok(sd) => {
            rows.push(format!(
                "silence_parameters,{},{},{},{},{},{:.6},{},{}",
                sd.stream_index,
                sd.sample_rate,
                sd.channels,
                sd.samples,
                fmt_num2(THRESHOLD_DB),
                threshold_amplitude(),
                fmt_num2(MIN_DURATION),
                min_samples(sd.sample_rate)
            ));
            for seg in &sd.segments {
                let sr = if sd.sample_rate == 0 { 0.0 } else { sd.sample_rate as f64 };
                let start_sec = if sr == 0.0 { 0.0 } else { seg.start as f64 / sr };
                let end_sec = if sr == 0.0 { 0.0 } else { seg.end as f64 / sr };
                let dur_sec = end_sec - start_sec;
                rows.push(format!(
                    "segment,{},{},{},{},{},{}",
                    seg.start,
                    seg.end,
                    fmt_duration(start_sec),
                    fmt_duration(end_sec),
                    fmt_duration(dur_sec),
                    opt_num2_csv(seg.peak)
                ));
            }
            let (seg_count, total_silent_samples, total_silent_duration, silent_ratio) =
                silence_summary(sd);
            rows.push(format!(
                "silence_summary,{},{},{},{}",
                seg_count,
                total_silent_samples,
                fmt_duration(total_silent_duration),
                fmt_duration(silent_ratio)
            ));
        }
        Section::Unavailable { code, message } => {
            rows.push(format!(
                "unavailable,silence,{},{}",
                csv_escape(code),
                csv_escape(message)
            ));
        }
    }

    match &d.loudness {
        Section::Ok(ld) => {
            let m = &ld.measurement;
            rows.push(format!(
                "loudness,{},{},{},{},{},{},{}",
                ld.stream_index,
                opt_num2_csv(m.integrated_lufs),
                opt_num2_csv(m.true_peak_dbtp),
                opt_num2_csv(m.sample_peak_dbfs),
                opt_num1_csv(m.lra_lu),
                opt_num2_csv(m.momentary_max_lufs),
                opt_num2_csv(m.shortterm_max_lufs)
            ));
        }
        Section::Unavailable { code, message } => {
            rows.push(format!(
                "unavailable,loudness,{},{}",
                csv_escape(code),
                csv_escape(message)
            ));
        }
    }

    rows.push(format!(
        "unavailable,scenes,decode_required,{}",
        csv_escape("scene detection requires the video decode foundation, which is not part of analyze v1")
    ));

    for c in &d.checks {
        rows.push(format!(
            "check,{},{},{},{}",
            csv_escape(&c.name),
            csv_escape(&c.expected),
            csv_escape(&c.actual),
            if c.ok { "true" } else { "false" }
        ));
    }

    rows.push("verified,true".to_string());

    rows.join("\n")
}

// ===================== CLI / pipeline =====================
struct Args { format: String, output: Option<String>, overwrite: bool, input: String }

fn parse_args(args: &[String]) -> Option<Args> {
    let mut format: Option<String> = None;
    let mut output: Option<String> = None;
    let mut overwrite = false;
    let mut positional: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if let Some(v) = a.strip_prefix("--format=") {
            if v.is_empty() { return None; }
            format = Some(v.to_string());
            i += 1;
        } else if a == "--format" {
            i += 1;
            if i >= args.len() { return None; }
            if args[i].is_empty() { return None; }
            format = Some(args[i].clone());
            i += 1;
        } else if let Some(v) = a.strip_prefix("--output=") {
            output = Some(v.to_string());
            i += 1;
        } else if a == "--output" {
            i += 1;
            if i >= args.len() { return None; }
            output = Some(args[i].clone());
            i += 1;
        } else if a == "--overwrite" {
            overwrite = true;
            i += 1;
        } else if a.starts_with('-') {
            return None;
        } else {
            if positional.is_some() { return None; }
            positional = Some(a.clone());
            i += 1;
        }
    }
    let format = format.unwrap_or_else(|| "json".to_string());
    if format != "json" && format != "xml" && format != "csv" { return None; }
    let input = positional?;
    Some(Args { format, output, overwrite, input })
}

fn perr(e: probe_impl::PErr) -> PErr {
    PErr { code: e.code.to_string(), category: e.category.to_string(), message: e.message }
}

fn aerr(e: aac_impl::PErr) -> PErr {
    PErr { code: e.code, category: e.category, message: e.message }
}

fn paths_equal(a: &str, b: &str) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(pa), Ok(pb)) => pa == pb,
        _ => a == b,
    }
}

fn quantize_interleave(pcm: &[Vec<f32>], channels: usize, frames: usize) -> Vec<f64> {
    let mut out = Vec::with_capacity(frames * channels);
    for i in 0..frames {
        for c in 0..channels {
            let x = pcm[c][i];
            let s = ((x.clamp(-1.0, 1.0) * 32767.0).round()) as i16;
            out.push(s as f64 / 32768.0);
        }
    }
    out
}

fn audio_sections(kind: &str, data: &[u8], streams: &[probe_impl::Stream]) -> (Section<SilenceData>, Section<LoudnessData>, Vec<CheckResult>) {
    let unavailable = |code: &str, message: String| -> (Section<SilenceData>, Section<LoudnessData>, Vec<CheckResult>) {
        (
            Section::Unavailable { code: code.to_string(), message: message.clone() },
            Section::Unavailable { code: code.to_string(), message },
            vec![],
        )
    };

    let audio_stream = streams.iter().find(|s| s.codec_type == "audio");
    let stream = match audio_stream {
        None => return unavailable("no_audio_track", "input has no audio stream".to_string()),
        Some(s) => s,
    };
    let stream_index = stream.index;

    let (samples, frames, expected_count, sample_rate, channels): (Vec<f64>, u64, u64, u32, usize) = match kind {
        "wav" => {
            let codec_name = stream.codec_name.as_str();
            if !matches!(codec_name, "pcm_s16le" | "pcm_s24le" | "pcm_s32le" | "pcm_u8") {
                return unavailable("unsupported_format", format!("unsupported wav codec for measurement: {}", codec_name));
            }
            if let Some(c) = stream.channels {
                if c == 0 || c > 2 {
                    return unavailable("unsupported_format", "channels must be 1 or 2".to_string());
                }
            }
            match parse_wav(data) {
                Err(e) => return unavailable(&e.code, e.message),
                Ok(w) => (w.samples, w.samples_per_channel_decoded, w.samples_per_channel_header, w.sample_rate, w.channels as usize),
            }
        }
        "mp3" => match mp3::decode_mp3(data) {
            Err(e) => return unavailable(&e.code, e.message),
            Ok((decoded, info)) => {
                let channels = decoded.channels;
                if channels == 0 || channels > 2 {
                    return unavailable("unsupported_format", "channels must be 1 or 2".to_string());
                }
                let frames = decoded.pcm.iter().map(|c| c.len()).min().unwrap_or(0) as u64;
                let samples = quantize_interleave(&decoded.pcm, channels, frames as usize);
                (samples, frames, info.total_samples, decoded.sample_rate, channels)
            }
        },
        "mp4" => {
            let input = match aac_impl::parse_input(data).map_err(aerr) {
                Err(e) => return unavailable(&e.code, e.message),
                Ok(i) => i,
            };
            let track = match input.audio_tracks.first() {
                None => return unavailable("no_audio_track", "input has no audio stream".to_string()),
                Some(t) => t,
            };
            if track.codec_name != "aac" {
                return unavailable("unsupported_codec", format!("unsupported audio codec for measurement: {}", track.codec_name));
            }
            if let Some(oti) = track.object_type_indication {
                if oti != 0x40 {
                    return unavailable("unsupported_codec", format!("unsupported AAC object type indication: 0x{:02x}", oti));
                }
            }
            let decoded = match aac_impl::decode_aac(track).map_err(aerr) {
                Err(e) => return unavailable(&e.code, e.message),
                Ok(d) => d,
            };
            let channels = decoded.channels;
            if channels == 0 || channels > 2 {
                return unavailable("unsupported_format", "channels must be 1 or 2".to_string());
            }
            let frames = decoded.pcm.iter().map(|c| c.len()).min().unwrap_or(0) as u64;
            let samples = quantize_interleave(&decoded.pcm, channels, frames as usize);
            let expected_count = (decoded.frames_decoded as u64).saturating_mul(1024).saturating_sub(decoded.priming_skipped as u64);
            (samples, frames, expected_count, decoded.sample_rate, channels)
        }
        _ => return unavailable("unsupported_format", "unsupported input kind".to_string()),
    };

    let check1 = CheckResult {
        name: "audio_sample_count".to_string(),
        expected: expected_count.to_string(),
        actual: frames.to_string(),
        ok: expected_count == frames,
    };

    let amp = 10f64.powf(-60.0 / 20.0);
    let v = (2.0 * sample_rate as f64).ceil();
    let min_samples = if v >= u64::MAX as f64 { u64::MAX } else { v as u64 };

    let segments1 = scan_primary(&samples, channels, frames as usize, amp, min_samples);
    let segments2 = scan_blockwise(&samples, channels, frames as usize, amp, min_samples);

    let check2 = CheckResult {
        name: "silence_segments_rescan".to_string(),
        expected: segments1.len().to_string(),
        actual: segments2.len().to_string(),
        ok: segments1.len() == segments2.len()
            && segments1.iter().zip(segments2.iter()).all(|(a, b)| a.0 == b.0 && a.1 == b.1),
    };

    let silence_data = SilenceData {
        stream_index,
        sample_rate,
        channels,
        samples: frames,
        segments: segments1.iter().map(|&(s, e, peak)| Seg { start: s, end: e, peak: amp_to_dbfs(peak) }).collect(),
    };

    let loudness_data = LoudnessData {
        stream_index,
        measurement: measure(&samples, channels, sample_rate),
    };

    (Section::Ok(silence_data), Section::Ok(loudness_data), vec![check1, check2])
}


fn kf_equal(a: &[KfTrack], b: &[KfTrack]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b.iter()).all(|(x, y)| match (x, y) {
        (KfTrack::Ok(xo), KfTrack::Ok(yo)) => {
            xo.stream_index == yo.stream_index && xo.times == yo.times
        }
        (
            KfTrack::Unavailable {
                stream_index: xi,
                code: xc,
                ..
            },
            KfTrack::Unavailable {
                stream_index: yi,
                code: yc,
                ..
            },
        ) => xi == yi && xc == yc,
        _ => false,
    })
}

fn kf_total_times(tracks: &[KfTrack]) -> usize {
    tracks
        .iter()
        .map(|t| match t {
            KfTrack::Ok(o) => o.times.len(),
            _ => 0,
        })
        .sum()
}

fn run(args: &Args) -> R<Option<String>> {
    if let Some(out) = &args.output {
        if paths_equal(out, &args.input) {
            return Err(io_err(
                "output_is_input",
                "output path is the same as the input file",
            ));
        }
        if Path::new(out).exists() && !args.overwrite {
            return Err(io_err(
                "output_exists",
                &format!("output file already exists: {}", out),
            ));
        }
    }

    if !Path::new(&args.input).exists() {
        return Err(io_err(
            "file_not_found",
            &format!("input file not found: {}", args.input),
        ));
    }
    let data = fs::read(&args.input)
        .map_err(|e| io_err("io_error", &format!("failed to read input file: {}", e)))?;

    let kind = match probe_impl::detect_format(&data) {
        Some(k) => k,
        None => return Err(unsupported("unsupported_format", "unrecognized file format")),
    };

    let (streams, format_info) = match kind {
        "mp4" => probe_impl::parse_mp4(&data),
        "mp3" => probe_impl::parse_mp3(&data),
        _ => probe_impl::parse_wav(&data),
    }
    .map_err(perr)?;

    let (keyframes, chapters) = if kind == "mp4" {
        (
            derive_keyframes(&data, &streams),
            derive_chapters(&data, format_info.duration),
        )
    } else {
        (Vec::new(), ChaptersResult::Ok(Vec::new()))
    };

    let (silence, loudness, mut checks) = audio_sections(kind, &data, &streams);

    if kind == "mp4" && streams.iter().any(|s| s.codec_type == "video") {
        let rescan = derive_keyframes_rescan(&data, &streams);
        checks.push(CheckResult {
            name: "keyframes_rescan".to_string(),
            expected: kf_total_times(&keyframes).to_string(),
            actual: kf_total_times(&rescan).to_string(),
            ok: kf_equal(&keyframes, &rescan),
        });
    }

    let failed: Vec<&str> = checks
        .iter()
        .filter(|c| !c.ok)
        .map(|c| c.name.as_str())
        .collect();
    if !failed.is_empty() {
        return Err(verification_failed(
            "mismatch",
            &format!("verification failed: {}", failed.join(", ")),
        ));
    }

    let report_data = ReportData {
        path: args.input.clone(),
        streams,
        format: format_info,
        keyframes,
        chapters,
        silence,
        loudness,
        checks,
    };
    let report = render_report(&report_data, &args.format);

    if let Some(out) = &args.output {
        let content = if report.ends_with('\n') {
            report
        } else {
            format!("{}\n", report)
        };

        // Write to a temp file in the same directory as the output, run the exit
        // verification against the temp file, and only then rename it onto the
        // output path (spec §2.1 / §14). Until the rename succeeds the output
        // path is never touched, so a pre-existing file keeps its original
        // contents on any failure, with or without --overwrite.
        let temp_path = format!("{}.part", out);

        let _ = fs::remove_file(&temp_path);

        if let Err(e) = fs::write(&temp_path, &content) {
            let _ = fs::remove_file(&temp_path);
            return Err(io_err("write_failed", &format!("failed to write temp output: {}", e)));
        }

        let readback = match fs::read(&temp_path) {
            Ok(bytes) => bytes,
            Err(e) => {
                let _ = fs::remove_file(&temp_path);
                return Err(verification_failed(
                    "probe_unavailable",
                    &format!("failed to read back temp output: {}", e),
                ));
            }
        };

        if readback != content.as_bytes() {
            let _ = fs::remove_file(&temp_path);
            return Err(verification_failed("mismatch", "temp output readback did not match written content"));
        }

        if let Err(e) = fs::rename(&temp_path, out) {
            let _ = fs::remove_file(&temp_path);
            return Err(io_err("write_failed", &format!("failed to rename temp output to final path: {}", e)));
        }

        return Ok(None);
    }
    Ok(Some(report))
}

fn real_main() -> i32 {
    let mut rec = usage::Usage::start("analyze", &["--format", "--output", "--overwrite"]);
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(&raw_args) {
        Some(a) => a,
        None => {
            eprintln!("Usage: analyze [--format json|xml|csv] [--output <path>] [--overwrite] <file>");
            rec.set_end("usage", None);
            return 2;
        }
    };
    rec.set_files(&[args.input.as_str()]);
    match run(&args) {
        Ok(Some(report)) => {
            println!("{}", report);
            0
        }
        Ok(None) => 0,
        Err(e) => {
            eprintln!("{}", err_json_spaced(&e));
            rec.set_end(&e.category, Some(&e.code));
            1
        }
    }
}

fn main() {
    let code = real_main();
    let _ = std::io::Write::flush(&mut std::io::stdout());
    std::process::exit(code);
}