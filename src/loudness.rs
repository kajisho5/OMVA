#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};

#[path = "usage.rs"]
mod usage;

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

fn abs_path(p: &str) -> PathBuf {
    let path = Path::new(p);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(cwd) => cwd.join(path),
            Err(_) => path.to_path_buf(),
        }
    }
}

fn paths_equal(a: &str, b: &str) -> bool {
    abs_path(a) == abs_path(b)
}

// ---------------- WAV parsing ----------------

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

// ---------------- Loudness measurement ----------------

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

// K-weighting filter (loudness specification §3.2): the analog prototypes
// behind the coefficient tables of BS.1770, mapped to the actual sample rate
// (not hardcoded to 48 kHz).
fn k_weight_filters(fs: f64) -> (Biquad, Biquad) {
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
    let a0_of = |k: f64| 1.0 + k / qb + k * k;
    let a0b = a0_of(kb);
    // BS.1770 gives this stage the numerator 1, -2, 1 at 48 kHz, not divided
    // by a0. That is a passband gain of a0 at 48 kHz (+0.043 dB), which the
    // constant -0.691 presupposes. The same gain is kept at every sample rate.
    let n = a0_of((pi * f0b / 48000.0).tan()) / a0b;
    let a1b = 2.0 * (kb * kb - 1.0) / a0b;
    let a2b = (1.0 - kb / qb + kb * kb) / a0b;
    let stage2 = Biquad::new(n, -2.0 * n, n, a1b, a2b);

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

// True-peak estimation: 4x oversampling of the raw (unfiltered) samples per
// channel using a windowed-sinc interpolator (31-tap sinc, Blackman window),
// per ITU-R BS.1770 Annex 2 guidance.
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

fn lra_from_shortterm(st_values: &[f64], l_abs: f64) -> Option<f64> {
    let thr = l_abs - 20.0;
    let mut gated: Vec<f64> = st_values
        .iter()
        .cloned()
        .filter(|s| *s > -70.0 && *s > thr && s.is_finite())
        .collect();
    if gated.is_empty() {
        None
    } else {
        gated.sort_by(|a, b| a.total_cmp(b));
        let p10 = percentile(&gated, 10.0);
        let p95 = percentile(&gated, 95.0);
        Some(p95 - p10)
    }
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

    let lra = l_abs_opt.and_then(|l_abs| lra_from_shortterm(&st_values, l_abs));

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

// ---------------- CLI / Args ----------------

struct Args {
    format: String,
    input: String,
    output: Option<String>,
    target: Option<String>,
    true_peak: Option<String>,
    overwrite: bool,
}

fn parse_args(args: &[String]) -> Option<Args> {
    let mut format = "json".to_string();
    let mut input: Option<String> = None;
    let mut output: Option<String> = None;
    let mut target: Option<String> = None;
    let mut true_peak: Option<String> = None;
    let mut overwrite = false;

    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        match a.as_str() {
            "--format" => {
                i += 1;
                let v = args.get(i)?;
                if v != "json" && v != "xml" && v != "csv" {
                    return None;
                }
                format = v.clone();
            }
            "--output" => {
                i += 1;
                let v = args.get(i)?;
                output = Some(v.clone());
            }
            "--target" => {
                i += 1;
                let v = args.get(i)?;
                target = Some(v.clone());
            }
            "--true-peak" => {
                i += 1;
                let v = args.get(i)?;
                true_peak = Some(v.clone());
            }
            "--overwrite" => {
                overwrite = true;
            }
            s if s.starts_with("--") => {
                return None;
            }
            _ => {
                if input.is_some() {
                    return None;
                }
                input = Some(a.clone());
            }
        }
        i += 1;
    }
    let input = input?;
    Some(Args {
        format,
        input,
        output,
        target,
        true_peak,
        overwrite,
    })
}

fn read_input_file(path: &str) -> R<Vec<u8>> {
    if !Path::new(path).exists() {
        return Err(io_err(
            "file_not_found",
            &format!("input file not found: {}", path),
        ));
    }
    fs::read(path).map_err(|e| io_err("io_error", &format!("failed to read input file: {}", e)))
}

fn write_wav(path: &str, samples: &[f64], channels: u16, sample_rate: u32, bits_per_sample: u16) -> R<()> {
    let bytes_per_sample = (bits_per_sample / 8) as u32;
    let block_align = channels as u32 * bytes_per_sample;
    let byte_rate = sample_rate * block_align;
    let data_size = samples.len() as u32 * bytes_per_sample;

    let mut buf: Vec<u8> = Vec::with_capacity(44 + data_size as usize);
    buf.extend_from_slice(b"RIFF");
    let riff_size = 36u32.wrapping_add(data_size);
    buf.extend_from_slice(&riff_size.to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&channels.to_le_bytes());
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    buf.extend_from_slice(&byte_rate.to_le_bytes());
    buf.extend_from_slice(&(block_align as u16).to_le_bytes());
    buf.extend_from_slice(&bits_per_sample.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_size.to_le_bytes());

    match bits_per_sample {
        8 => {
            for &x in samples {
                let v = (x * 128.0).round() + 128.0;
                let v = v.max(0.0).min(255.0) as u8;
                buf.push(v);
            }
        }
        16 => {
            for &x in samples {
                let v = (x * 32768.0).round();
                let v = v.max(-32768.0).min(32767.0) as i32 as i16;
                buf.extend_from_slice(&v.to_le_bytes());
            }
        }
        24 => {
            for &x in samples {
                let v = (x * 8388608.0).round();
                let v = v.max(-8388608.0).min(8388607.0) as i32;
                let b = v.to_le_bytes();
                buf.push(b[0]);
                buf.push(b[1]);
                buf.push(b[2]);
            }
        }
        32 => {
            for &x in samples {
                let v = (x * 2147483648.0).round();
                let v = v.max(-2147483648.0).min(2147483647.0) as i32;
                buf.extend_from_slice(&v.to_le_bytes());
            }
        }
        _ => return Err(io_err("io_error", "unsupported bits_per_sample for writing")),
    }

    fs::write(path, &buf).map_err(|e| io_err("write_failed", &format!("failed to write output file: {}", e)))
}

// ---------------- Report rendering ----------------

fn render_measure_json(
    input_path: &str,
    wav: &WavInfo,
    samples_per_channel: u64,
    duration: f64,
    m: &Measurement,
) -> String {
    let mut s = String::new();
    s.push_str("{\n");
    s.push_str("  \"input\": {\n");
    s.push_str(&format!("    \"path\": \"{}\",\n", json_escape(input_path)));
    s.push_str("    \"format_name\": \"wav\",\n");
    s.push_str(&format!("    \"sample_rate\": {},\n", wav.sample_rate));
    s.push_str(&format!("    \"channels\": {},\n", wav.channels));
    s.push_str(&format!("    \"samples\": {},\n", samples_per_channel));
    s.push_str(&format!("    \"duration\": {}\n", fmt_duration(duration)));
    s.push_str("  },\n");
    s.push_str("  \"measurement\": {\n");
    s.push_str(&format!(
        "    \"integrated_lufs\": {},\n",
        opt_num2_json(m.integrated_lufs)
    ));
    s.push_str(&format!(
        "    \"true_peak_dbtp\": {},\n",
        opt_num2_json(m.true_peak_dbtp)
    ));
    s.push_str(&format!(
        "    \"sample_peak_dbfs\": {},\n",
        opt_num2_json(m.sample_peak_dbfs)
    ));
    s.push_str(&format!("    \"lra_lu\": {},\n", opt_num1_json(m.lra_lu)));
    s.push_str(&format!(
        "    \"momentary_max_lufs\": {},\n",
        opt_num2_json(m.momentary_max_lufs)
    ));
    if let Some(note) = &m.note {
        s.push_str(&format!(
            "    \"shortterm_max_lufs\": {},\n",
            opt_num2_json(m.shortterm_max_lufs)
        ));
        s.push_str(&format!("    \"note\": \"{}\"\n", json_escape(note)));
    } else {
        s.push_str(&format!(
            "    \"shortterm_max_lufs\": {}\n",
            opt_num2_json(m.shortterm_max_lufs)
        ));
    }
    s.push_str("  }\n");
    s.push_str("}");
    s
}

fn render_measure_xml(
    input_path: &str,
    wav: &WavInfo,
    samples_per_channel: u64,
    duration: f64,
    m: &Measurement,
) -> String {
    let mut s = String::new();
    s.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    s.push_str("<loudness>\n");
    s.push_str(&format!(
        "  <input path=\"{}\" format_name=\"wav\" sample_rate=\"{}\" channels=\"{}\" samples=\"{}\" duration=\"{}\"/>\n",
        xml_escape(input_path),
        wav.sample_rate,
        wav.channels,
        samples_per_channel,
        fmt_duration(duration)
    ));
    let mut meas = String::from("  <measurement");
    meas.push_str(&xml_attr_opt_num("integrated_lufs", m.integrated_lufs, false));
    meas.push_str(&xml_attr_opt_num("true_peak_dbtp", m.true_peak_dbtp, false));
    meas.push_str(&xml_attr_opt_num("sample_peak_dbfs", m.sample_peak_dbfs, false));
    meas.push_str(&xml_attr_opt_num("lra_lu", m.lra_lu, true));
    meas.push_str(&xml_attr_opt_num("momentary_max_lufs", m.momentary_max_lufs, false));
    meas.push_str(&xml_attr_opt_num("shortterm_max_lufs", m.shortterm_max_lufs, false));
    if let Some(note) = &m.note {
        meas.push_str(&format!(" note=\"{}\"", xml_escape(note)));
    }
    meas.push_str("/>\n");
    s.push_str(&meas);
    s.push_str("</loudness>");
    s
}

fn render_measure_csv(
    input_path: &str,
    wav: &WavInfo,
    samples_per_channel: u64,
    duration: f64,
    m: &Measurement,
) -> String {
    let mut rows: Vec<String> = Vec::new();
    rows.push(format!(
        "input,{},wav,{},{},{},{}",
        csv_escape(input_path),
        wav.sample_rate,
        wav.channels,
        samples_per_channel,
        fmt_duration(duration)
    ));
    rows.push(format!(
        "measurement,{},{},{},{}",
        opt_num2_csv(m.integrated_lufs),
        opt_num2_csv(m.true_peak_dbtp),
        opt_num2_csv(m.sample_peak_dbfs),
        opt_num1_csv(m.lra_lu)
    ));
    rows.join("\n")
}

fn render_measure_report(
    format: &str,
    input_path: &str,
    wav: &WavInfo,
    samples_per_channel: u64,
    duration: f64,
    m: &Measurement,
) -> String {
    match format {
        "xml" => render_measure_xml(input_path, wav, samples_per_channel, duration, m),
        "csv" => render_measure_csv(input_path, wav, samples_per_channel, duration, m),
        _ => render_measure_json(input_path, wav, samples_per_channel, duration, m),
    }
}

fn render_normalize_json(
    input_path: &str,
    wav: &WavInfo,
    samples_per_channel: u64,
    duration: f64,
    m: &Measurement,
    target: f64,
    true_peak_ceiling: Option<f64>,
    gain_db: f64,
    output_path: &str,
    size: u64,
    checks: &[CheckResult],
) -> String {
    let mut s = String::new();
    s.push_str("{\n");
    s.push_str("  \"input\": {\n");
    s.push_str(&format!("    \"path\": \"{}\",\n", json_escape(input_path)));
    s.push_str("    \"format_name\": \"wav\",\n");
    s.push_str(&format!("    \"sample_rate\": {},\n", wav.sample_rate));
    s.push_str(&format!("    \"channels\": {},\n", wav.channels));
    s.push_str(&format!("    \"samples\": {},\n", samples_per_channel));
    s.push_str(&format!("    \"duration\": {}\n", fmt_duration(duration)));
    s.push_str("  },\n");
    s.push_str("  \"measurement\": {\n");
    s.push_str(&format!(
        "    \"integrated_lufs\": {},\n",
        opt_num2_json(m.integrated_lufs)
    ));
    s.push_str(&format!(
        "    \"true_peak_dbtp\": {},\n",
        opt_num2_json(m.true_peak_dbtp)
    ));
    s.push_str(&format!(
        "    \"sample_peak_dbfs\": {},\n",
        opt_num2_json(m.sample_peak_dbfs)
    ));
    s.push_str(&format!("    \"lra_lu\": {},\n", opt_num1_json(m.lra_lu)));
    s.push_str(&format!(
        "    \"momentary_max_lufs\": {},\n",
        opt_num2_json(m.momentary_max_lufs)
    ));
    if let Some(note) = &m.note {
        s.push_str(&format!(
            "    \"shortterm_max_lufs\": {},\n",
            opt_num2_json(m.shortterm_max_lufs)
        ));
        s.push_str(&format!("    \"note\": \"{}\"\n", json_escape(note)));
    } else {
        s.push_str(&format!(
            "    \"shortterm_max_lufs\": {}\n",
            opt_num2_json(m.shortterm_max_lufs)
        ));
    }
    s.push_str("  },\n");
    s.push_str("  \"target\": {\n");
    if let Some(ceiling) = true_peak_ceiling {
        s.push_str(&format!("    \"integrated_lufs\": {},\n", fmt_num2(target)));
        s.push_str(&format!("    \"true_peak_dbtp\": {}\n", fmt_num2(ceiling)));
    } else {
        s.push_str(&format!("    \"integrated_lufs\": {}\n", fmt_num2(target)));
    }
    s.push_str("  },\n");
    s.push_str(&format!("  \"applied_gain_db\": {},\n", fmt_num2(gain_db)));
    s.push_str("  \"output\": {\n");
    s.push_str(&format!("    \"path\": \"{}\",\n", json_escape(output_path)));
    s.push_str(&format!("    \"size\": {}\n", size));
    s.push_str("  },\n");
    s.push_str("  \"verified\": true,\n");
    s.push_str("  \"checks\": [\n");
    for (i, c) in checks.iter().enumerate() {
        s.push_str("    {\n");
        s.push_str(&format!("      \"name\": \"{}\",\n", json_escape(&c.name)));
        s.push_str(&format!("      \"expected\": \"{}\",\n", json_escape(&c.expected)));
        s.push_str(&format!("      \"actual\": \"{}\",\n", json_escape(&c.actual)));
        s.push_str(&format!("      \"ok\": {}\n", c.ok));
        if i + 1 < checks.len() {
            s.push_str("    },\n");
        } else {
            s.push_str("    }\n");
        }
    }
    s.push_str("  ]\n");
    s.push_str("}");
    s
}

fn render_normalize_xml(
    input_path: &str,
    wav: &WavInfo,
    samples_per_channel: u64,
    duration: f64,
    m: &Measurement,
    target: f64,
    true_peak_ceiling: Option<f64>,
    gain_db: f64,
    output_path: &str,
    size: u64,
    checks: &[CheckResult],
) -> String {
    let mut s = String::new();
    s.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    s.push_str("<loudness verified=\"true\">\n");
    s.push_str(&format!(
        "  <input path=\"{}\" format_name=\"wav\" sample_rate=\"{}\" channels=\"{}\" samples=\"{}\" duration=\"{}\"/>\n",
        xml_escape(input_path),
        wav.sample_rate,
        wav.channels,
        samples_per_channel,
        fmt_duration(duration)
    ));
    let mut meas = String::from("  <measurement");
    meas.push_str(&xml_attr_opt_num("integrated_lufs", m.integrated_lufs, false));
    meas.push_str(&xml_attr_opt_num("true_peak_dbtp", m.true_peak_dbtp, false));
    meas.push_str(&xml_attr_opt_num("sample_peak_dbfs", m.sample_peak_dbfs, false));
    meas.push_str(&xml_attr_opt_num("lra_lu", m.lra_lu, true));
    meas.push_str(&xml_attr_opt_num("momentary_max_lufs", m.momentary_max_lufs, false));
    meas.push_str(&xml_attr_opt_num("shortterm_max_lufs", m.shortterm_max_lufs, false));
    if let Some(note) = &m.note {
        meas.push_str(&format!(" note=\"{}\"", xml_escape(note)));
    }
    meas.push_str("/>\n");
    s.push_str(&meas);

    let mut tgt = format!("  <target integrated_lufs=\"{}\"", fmt_num2(target));
    if let Some(ceiling) = true_peak_ceiling {
        tgt.push_str(&format!(" true_peak_dbtp=\"{}\"", fmt_num2(ceiling)));
    }
    tgt.push_str("/>\n");
    s.push_str(&tgt);

    s.push_str(&format!("  <applied_gain_db value=\"{}\"/>\n", fmt_num2(gain_db)));
    s.push_str(&format!(
        "  <output path=\"{}\" size=\"{}\"/>\n",
        xml_escape(output_path),
        size
    ));
    s.push_str("  <checks>\n");
    for c in checks {
        s.push_str(&format!(
            "    <check name=\"{}\" expected=\"{}\" actual=\"{}\" ok=\"{}\"/>\n",
            xml_escape(&c.name),
            xml_escape(&c.expected),
            xml_escape(&c.actual),
            c.ok
        ));
    }
    s.push_str("  </checks>\n");
    s.push_str("</loudness>");
    s
}

fn render_normalize_csv(
    input_path: &str,
    wav: &WavInfo,
    samples_per_channel: u64,
    duration: f64,
    m: &Measurement,
    target: f64,
    true_peak_ceiling: Option<f64>,
    gain_db: f64,
    output_path: &str,
    size: u64,
    checks: &[CheckResult],
) -> String {
    let mut rows: Vec<String> = Vec::new();
    rows.push(format!(
        "input,{},wav,{},{},{},{}",
        csv_escape(input_path),
        wav.sample_rate,
        wav.channels,
        samples_per_channel,
        fmt_duration(duration)
    ));
    rows.push(format!(
        "measurement,{},{},{},{}",
        opt_num2_csv(m.integrated_lufs),
        opt_num2_csv(m.true_peak_dbtp),
        opt_num2_csv(m.sample_peak_dbfs),
        opt_num1_csv(m.lra_lu)
    ));
    let tp_csv = match true_peak_ceiling {
        Some(v) => fmt_num2(v),
        None => "".to_string(),
    };
    rows.push(format!("target,{},{}", fmt_num2(target), tp_csv));
    rows.push(format!("applied_gain_db,{}", fmt_num2(gain_db)));
    rows.push(format!("output,{},{}", csv_escape(output_path), size));
    for c in checks {
        rows.push(format!(
            "check,{},{},{},{}",
            csv_escape(&c.name),
            csv_escape(&c.expected),
            csv_escape(&c.actual),
            c.ok
        ));
    }
    rows.push("verified,true".to_string());
    rows.join("\n")
}

fn render_normalize_report(
    format: &str,
    input_path: &str,
    wav: &WavInfo,
    samples_per_channel: u64,
    duration: f64,
    m: &Measurement,
    target: f64,
    true_peak_ceiling: Option<f64>,
    gain_db: f64,
    output_path: &str,
    size: u64,
    checks: &[CheckResult],
) -> String {
    match format {
        "xml" => render_normalize_xml(
            input_path,
            wav,
            samples_per_channel,
            duration,
            m,
            target,
            true_peak_ceiling,
            gain_db,
            output_path,
            size,
            checks,
        ),
        "csv" => render_normalize_csv(
            input_path,
            wav,
            samples_per_channel,
            duration,
            m,
            target,
            true_peak_ceiling,
            gain_db,
            output_path,
            size,
            checks,
        ),
        _ => render_normalize_json(
            input_path,
            wav,
            samples_per_channel,
            duration,
            m,
            target,
            true_peak_ceiling,
            gain_db,
            output_path,
            size,
            checks,
        ),
    }
}

// ---------------- Core run() logic ----------------

fn run(args: &Args) -> R<String> {
    let has_output = args.output.is_some();
    let has_target = args.target.is_some();
    let has_true_peak = args.true_peak.is_some();

    if has_output && !has_target {
        return Err(PErr::new(
            "invalid_argument",
            "invalid_range",
            "--output requires --target",
        ));
    }
    if !has_output && (has_target || has_true_peak) {
        return Err(PErr::new(
            "invalid_argument",
            "invalid_range",
            "--target/--true-peak require --output",
        ));
    }

    let target_val: Option<f64> = if let Some(t) = &args.target {
        let v: f64 = t.parse().map_err(|_| {
            PErr::new(
                "invalid_argument",
                "invalid_range",
                format!("--target value '{}' is not numeric", t),
            )
        })?;
        if !v.is_finite() {
            return Err(PErr::new(
                "invalid_argument",
                "invalid_range",
                "--target must be a finite number",
            ));
        }
        Some(v)
    } else {
        None
    };

    let true_peak_ceiling: Option<f64> = if let Some(tp) = &args.true_peak {
        let v: f64 = tp.parse().map_err(|_| {
            PErr::new(
                "invalid_argument",
                "invalid_range",
                format!("--true-peak value '{}' is not numeric", tp),
            )
        })?;
        if !v.is_finite() {
            return Err(PErr::new(
                "invalid_argument",
                "invalid_range",
                "--true-peak must be a finite number",
            ));
        }
        if v > 0.0 {
            return Err(PErr::new(
                "invalid_argument",
                "invalid_range",
                "--true-peak must be <= 0.0",
            ));
        }
        Some(v)
    } else {
        None
    };

    if let Some(output) = &args.output {
        if paths_equal(&args.input, output) {
            return Err(io_err(
                "output_is_input",
                "output path must differ from input path",
            ));
        }
        if Path::new(output).exists() && !args.overwrite {
            return Err(io_err(
                "output_exists",
                "output file already exists; use --overwrite",
            ));
        }
    }

    let data = read_input_file(&args.input)?;
    let wav = parse_wav(&data)?;

    let samples_per_channel = wav.samples_per_channel_header;
    let duration = samples_per_channel as f64 / wav.sample_rate as f64;

    let measurement = measure(&wav.samples, wav.channels as usize, wav.sample_rate);

    if wav.samples_per_channel_decoded != samples_per_channel {
        return Err(PErr::new(
            "verification_failed",
            "mismatch",
            "decoded sample count does not match header-declared sample count",
        ));
    }

    if args.output.is_none() {
        return Ok(render_measure_report(
            &args.format,
            &args.input,
            &wav,
            samples_per_channel,
            duration,
            &measurement,
        ));
    }

    let output_path = args.output.as_ref().unwrap();
    let target = target_val.unwrap();

    let integrated = match measurement.integrated_lufs {
        Some(v) => v,
        None => {
            let reason = measurement
                .note
                .clone()
                .unwrap_or_else(|| "loudness is not measurable".to_string());
            return Err(PErr::new(
                "verification_failed",
                "target_unreachable",
                format!(
                    "target cannot be reached because the input loudness is not measurable: {}",
                    reason
                ),
            ));
        }
    };

    let gain_db = target - integrated;
    let predicted_tp = measurement.true_peak_dbtp.unwrap() + gain_db;

    if let Some(ceiling) = true_peak_ceiling {
        if predicted_tp > ceiling {
            return Err(PErr::new(
                "verification_failed",
                "target_unreachable",
                format!(
                    "required gain of {:.2} dB would produce a predicted true peak of {:.2} dBTP, exceeding the ceiling of {:.2} dBTP",
                    gain_db, predicted_tp, ceiling
                ),
            ));
        }
    }

    let linear_gain = 10f64.powf(gain_db / 20.0);
    let gained: Vec<f64> = wav.samples.iter().map(|&s| s * linear_gain).collect();

    let tmp_path = format!("{}.part", output_path);
    if let Err(e) = write_wav(&tmp_path, &gained, wav.channels, wav.sample_rate, wav.bits_per_sample) {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }

    let verify_result: R<(WavInfo, Measurement)> = (|| {
        let data2 = fs::read(&tmp_path)
            .map_err(|e| io_err("io_error", &format!("failed to read temp file: {}", e)))?;
        let wav2 = parse_wav(&data2)?;
        let m2 = measure(&wav2.samples, wav2.channels as usize, wav2.sample_rate);
        Ok((wav2, m2))
    })();

    let (wav2, m2) = match verify_result {
        Ok(v) => v,
        Err(_) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(PErr::new(
                "verification_failed",
                "probe_unavailable",
                "unable to re-read or re-measure the written output for verification",
            ));
        }
    };

    let mut checks: Vec<CheckResult> = Vec::new();
    let mut failed_integrated = false;

    let out_integrated_opt = m2.integrated_lufs;
    let integ_ok = match out_integrated_opt {
        Some(v) => (v - target).abs() <= 0.1,
        None => false,
    };
    if !integ_ok {
        failed_integrated = true;
    }
    checks.push(CheckResult {
        name: "integrated_loudness".to_string(),
        expected: fmt_num2(target),
        actual: match out_integrated_opt {
            Some(v) => fmt_num2(v),
            None => "null".to_string(),
        },
        ok: integ_ok,
    });

    if let Some(ceiling) = true_peak_ceiling {
        let out_tp = m2.true_peak_dbtp.unwrap_or(f64::INFINITY);
        let ok = out_tp <= ceiling;
        checks.push(CheckResult {
            name: "true_peak".to_string(),
            expected: format!("<= {}", fmt_num2(ceiling)),
            actual: fmt_num2(out_tp),
            ok,
        });
    }

    let sc_ok = wav2.samples_per_channel_header == samples_per_channel;
    checks.push(CheckResult {
        name: "sample_count".to_string(),
        expected: samples_per_channel.to_string(),
        actual: wav2.samples_per_channel_header.to_string(),
        ok: sc_ok,
    });

    let sr_ok = wav2.sample_rate == wav.sample_rate;
    checks.push(CheckResult {
        name: "sample_rate".to_string(),
        expected: wav.sample_rate.to_string(),
        actual: wav2.sample_rate.to_string(),
        ok: sr_ok,
    });

    let ch_ok = wav2.channels == wav.channels;
    checks.push(CheckResult {
        name: "channels".to_string(),
        expected: wav.channels.to_string(),
        actual: wav2.channels.to_string(),
        ok: ch_ok,
    });

    let any_failed = checks.iter().any(|c| !c.ok);
    if any_failed {
        let _ = fs::remove_file(&tmp_path);
        let failed_names: Vec<String> = checks
            .iter()
            .filter(|c| !c.ok)
            .map(|c| c.name.clone())
            .collect();
        let code = if failed_integrated {
            "target_unreachable"
        } else {
            "mismatch"
        };
        return Err(PErr::new(
            "verification_failed",
            code,
            format!("verification failed for: {}", failed_names.join(", ")),
        ));
    }

    // The rename itself replaces any existing output file (§5.4); the
    // existing file is not removed beforehand, so it stays untouched until
    // the verified temp file is in place.
    fs::rename(&tmp_path, output_path)
        .map_err(|e| io_err("write_failed", &format!("failed to rename temp file: {}", e)))?;

    let size = fs::metadata(output_path).map(|m| m.len()).unwrap_or(0);

    Ok(render_normalize_report(
        &args.format,
        &args.input,
        &wav,
        samples_per_channel,
        duration,
        &measurement,
        target,
        true_peak_ceiling,
        gain_db,
        output_path,
        size,
        &checks,
    ))
}

// ---------------- main ----------------

fn main() {
    let code = real_main();
    let _ = std::io::Write::flush(&mut std::io::stdout());
    std::process::exit(code);
}

fn real_main() -> i32 {
    let mut rec = usage::Usage::start(
        "loudness",
        &["--format", "--output", "--target", "--true-peak", "--overwrite"],
    );
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(&raw_args) {
        Some(a) => a,
        None => {
            eprintln!(
                "Usage: loudness [--format json|xml|csv] <input.wav> [--output <out.wav> --target <LUFS> [--true-peak <dBTP>] [--overwrite]]"
            );
            rec.set_end("usage", None);
            return 2;
        }
    };

    let mut files: Vec<&str> = vec![args.input.as_str()];
    if let Some(o) = &args.output {
        files.push(o.as_str());
    }
    rec.set_files(&files);

    match run(&args) {
        Ok(report) => {
            println!("{}", report);
            0
        }
        Err(e) => {
            eprintln!("{}", err_json_spaced(&e));
            rec.set_end(&e.category, Some(&e.code));
            1
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lra_handles_nan_and_infinite_without_panicking() {
        let values = vec![
            -20.0, -22.5, -18.3, -25.0, -30.0, -40.0,
            f64::NAN, f64::INFINITY, f64::NEG_INFINITY,
        ];
        let l_abs = -24.0;

        let result = lra_from_shortterm(&values, l_abs);

        match result {
            Some(v) => assert!(v.is_finite(), "expected finite LRA, got {}", v),
            None => panic!("expected Some(finite) LRA from mixed sane/nonfinite values"),
        }
    }

    #[test]
    fn lra_all_nonfinite_returns_none() {
        let values = vec![f64::NAN, f64::INFINITY, f64::NEG_INFINITY];
        let l_abs = -24.0;

        let result = lra_from_shortterm(&values, l_abs);

        assert!(result.is_none(), "expected None when every value is non-finite");
    }

    /// Tables 1 and 2 of BS.1770 Annex 1 (48 kHz), as b0, b1, b2, a1, a2.
    const BS1770_STAGE1: [f64; 5] =
        [1.53512485958697, -2.69169618940638, 1.19839281085285, -1.69065929318241, 0.73248077421585];
    const BS1770_STAGE2: [f64; 5] = [1.0, -2.0, 1.0, -1.99004745483398, 0.99007225036621];

    /// Response of the K-weighting at half the sample rate for an input of
    /// alternating sign, that is the passband gain of its second stage times
    /// the shelf gain of the first (loudness specification §3.2).
    fn gain_at_half_rate(rate: f64) -> f64 {
        let (mut s1, mut s2) = k_weight_filters(rate);
        let mut y = 0.0;
        for i in 0..rate as usize {
            y = s2.process(s1.process(if i % 2 == 0 { 1.0 } else { -1.0 }));
        }
        y.abs()
    }

    #[test]
    fn k_weighting_has_the_gain_of_the_bs1770_tables_at_every_rate() {
        let gain = |t: [f64; 5]| (t[0] - t[1] + t[2]) / (1.0 - t[3] + t[4]);
        let table = gain(BS1770_STAGE1) * gain(BS1770_STAGE2);
        for rate in [8000.0, 22050.0, 32000.0, 44100.0, 48000.0, 96000.0, 192000.0] {
            let got = gain_at_half_rate(rate);
            assert!((got - table).abs() < 1e-9, "{} Hz: {} instead of {}", rate, got, table);
        }
    }

    #[test]
    fn k_weighting_at_48_khz_is_the_filter_of_the_bs1770_tables() {
        // The impulse response of the tables' two biquads, sample by sample.
        let (mut s1, mut s2) = k_weight_filters(48000.0);
        let new = |t: [f64; 5]| Biquad::new(t[0], t[1], t[2], t[3], t[4]);
        let (mut t1, mut t2) = (new(BS1770_STAGE1), new(BS1770_STAGE2));
        for i in 0..4800 {
            let x = if i == 0 { 1.0 } else { 0.0 };
            let (got, want) = (s2.process(s1.process(x)), t2.process(t1.process(x)));
            assert!((got - want).abs() < 1e-12, "sample {}: {} instead of {}", i, got, want);
        }
    }

    /// BS.1770 Annex 1: a full-scale 997 Hz sine in one channel reads -3.01 LKFS.
    #[test]
    fn full_scale_997_hz_sine_reads_minus_3_01() {
        for rate in [32000u32, 44100, 48000, 96000] {
            let step = 2.0 * std::f64::consts::PI * 997.0 / rate as f64;
            let samples: Vec<f64> = (0..rate).map(|i| (i as f64 * step).sin()).collect();
            let got = measure(&samples, 1, rate).integrated_lufs.expect("a measurable signal");
            assert!((got + 3.01).abs() < 0.01, "{} Hz: {} LUFS", rate, got);
        }
    }
}
