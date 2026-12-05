#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};

#[path = "usage.rs"]
mod usage;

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

fn opt_num2_json(v: Option<f64>) -> String {
    match v {
        Some(x) => fmt_num2(x),
        None => "null".to_string(),
    }
}
fn opt_num2_csv(v: Option<f64>) -> String {
    match v {
        Some(x) => fmt_num2(x),
        None => "".to_string(),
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
            "channels > 2 are not supported in silence v0.1",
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

fn read_input_file(path: &str) -> R<Vec<u8>> {
    if !Path::new(path).exists() {
        return Err(io_err(
            "file_not_found",
            &format!("input file not found: {}", path),
        ));
    }
    fs::read(path).map_err(|e| io_err("io_error", &format!("failed to read input file: {}", e)))
}

// ---------------- argument parsing ----------------

struct Args {
    format: String,
    input: String,
    threshold: Option<String>,
    min_duration: Option<String>,
}

fn parse_args(args: &[String]) -> Option<Args> {
    let mut format = "json".to_string();
    let mut input: Option<String> = None;
    let mut threshold: Option<String> = None;
    let mut min_duration: Option<String> = None;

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
            "--threshold" => {
                i += 1;
                let v = args.get(i)?;
                threshold = Some(v.clone());
            }
            "--min-duration" => {
                i += 1;
                let v = args.get(i)?;
                min_duration = Some(v.clone());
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
        threshold,
        min_duration,
    })
}

fn parse_threshold(s: &str) -> R<f64> {
    let t = s.trim();
    let lower = t.to_ascii_lowercase();
    let core = if lower.ends_with("db") {
        &t[..t.len() - 2]
    } else {
        t
    };
    let core = core.trim();
    match core.parse::<f64>() {
        Ok(v) if v.is_finite() && v <= 0.0 => Ok(v),
        _ => Err(invalid_argument(
            "invalid_range",
            &format!("invalid --threshold value: {}", s),
        )),
    }
}

fn parse_min_duration(s: &str) -> R<f64> {
    match s.trim().parse::<f64>() {
        Ok(v) if v.is_finite() && v >= 0.0 => Ok(v),
        _ => Err(invalid_argument(
            "invalid_range",
            &format!("invalid --min-duration value: {}", s),
        )),
    }
}

// ---------------- detection ----------------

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

// Scan 1: single forward pass, tracks run start and run peak.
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

// Scan 2: block-wise pass (1024 frames per block); does not share run
// tracking code with scan_primary.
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

struct Segment {
    start: u64,
    end: u64,
    peak: Option<f64>,
}

struct ReportData {
    path: String,
    codec: String,
    sample_rate: u32,
    channels: u16,
    frames: u64,
    duration: f64,
    sample_peak_dbfs: Option<f64>,
    threshold_db: f64,
    threshold_amp: f64,
    min_duration: f64,
    min_samples: u64,
    segments: Vec<Segment>,
    segment_count: u64,
    total_silent_samples: u64,
    total_silent_duration: f64,
    silent_ratio: f64,
    checks: Vec<CheckResult>,
}

// ---------------- rendering ----------------

fn render_json(d: &ReportData) -> String {
    let mut s = String::new();
    s.push_str("{\n");
    s.push_str(&format!(
        "  \"input\": {{ \"path\": \"{}\", \"format_name\": \"wav\", \"codec\": \"{}\", \"sample_rate\": {}, \"channels\": {}, \"samples\": {}, \"duration\": {}, \"sample_peak_dbfs\": {} }},\n",
        json_escape(&d.path),
        d.codec,
        d.sample_rate,
        d.channels,
        d.frames,
        fmt_duration(d.duration),
        opt_num2_json(d.sample_peak_dbfs)
    ));
    s.push_str(&format!(
        "  \"parameters\": {{ \"threshold_db\": {}, \"threshold_amplitude\": {}, \"min_duration\": {}, \"min_samples\": {} }},\n",
        fmt_num2(d.threshold_db),
        format!("{:.6}", d.threshold_amp),
        fmt_num2(d.min_duration),
        d.min_samples
    ));
    if d.segments.is_empty() {
        s.push_str("  \"segments\": [],\n");
    } else {
        s.push_str("  \"segments\": [\n");
        for (i, seg) in d.segments.iter().enumerate() {
            let start_t = seg.start as f64 / d.sample_rate as f64;
            let end_t = seg.end as f64 / d.sample_rate as f64;
            let dur_t = (seg.end - seg.start) as f64 / d.sample_rate as f64;
            s.push_str(&format!(
                "    {{ \"start_sample\": {}, \"end_sample\": {}, \"start\": {}, \"end\": {}, \"duration\": {}, \"peak_dbfs\": {} }}{}\n",
                seg.start,
                seg.end,
                fmt_duration(start_t),
                fmt_duration(end_t),
                fmt_duration(dur_t),
                opt_num2_json(seg.peak),
                if i + 1 < d.segments.len() { "," } else { "" }
            ));
        }
        s.push_str("  ],\n");
    }
    s.push_str(&format!(
        "  \"summary\": {{ \"segment_count\": {}, \"total_silent_samples\": {}, \"total_silent_duration\": {}, \"silent_ratio\": {} }},\n",
        d.segment_count,
        d.total_silent_samples,
        fmt_duration(d.total_silent_duration),
        fmt_duration(d.silent_ratio)
    ));
    s.push_str("  \"verified\": true,\n");
    s.push_str("  \"checks\": [\n");
    for (i, c) in d.checks.iter().enumerate() {
        s.push_str(&format!(
            "    {{ \"name\": \"{}\", \"expected\": \"{}\", \"actual\": \"{}\", \"ok\": {} }}{}\n",
            json_escape(&c.name),
            json_escape(&c.expected),
            json_escape(&c.actual),
            c.ok,
            if i + 1 < d.checks.len() { "," } else { "" }
        ));
    }
    s.push_str("  ]\n");
    s.push_str("}");
    s
}

fn render_xml(d: &ReportData) -> String {
    let mut s = String::new();
    s.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    s.push_str("<silence verified=\"true\">\n");

    let mut input_line = format!(
        "  <input path=\"{}\" format_name=\"wav\" codec=\"{}\" sample_rate=\"{}\" channels=\"{}\" samples=\"{}\" duration=\"{}\"",
        xml_escape(&d.path),
        d.codec,
        d.sample_rate,
        d.channels,
        d.frames,
        fmt_duration(d.duration)
    );
    if let Some(p) = d.sample_peak_dbfs {
        input_line.push_str(&format!(" sample_peak_dbfs=\"{}\"", fmt_num2(p)));
    }
    input_line.push_str("/>\n");
    s.push_str(&input_line);

    s.push_str(&format!(
        "  <parameters threshold_db=\"{}\" threshold_amplitude=\"{}\" min_duration=\"{}\" min_samples=\"{}\"/>\n",
        fmt_num2(d.threshold_db),
        format!("{:.6}", d.threshold_amp),
        fmt_num2(d.min_duration),
        d.min_samples
    ));

    if d.segments.is_empty() {
        s.push_str("  <segments/>\n");
    } else {
        s.push_str("  <segments>\n");
        for seg in &d.segments {
            let start_t = seg.start as f64 / d.sample_rate as f64;
            let end_t = seg.end as f64 / d.sample_rate as f64;
            let dur_t = (seg.end - seg.start) as f64 / d.sample_rate as f64;
            let mut line = format!(
                "    <segment start_sample=\"{}\" end_sample=\"{}\" start=\"{}\" end=\"{}\" duration=\"{}\"",
                seg.start,
                seg.end,
                fmt_duration(start_t),
                fmt_duration(end_t),
                fmt_duration(dur_t)
            );
            if let Some(p) = seg.peak {
                line.push_str(&format!(" peak_dbfs=\"{}\"", fmt_num2(p)));
            }
            line.push_str("/>\n");
            s.push_str(&line);
        }
        s.push_str("  </segments>\n");
    }

    s.push_str(&format!(
        "  <summary segment_count=\"{}\" total_silent_samples=\"{}\" total_silent_duration=\"{}\" silent_ratio=\"{}\"/>\n",
        d.segment_count,
        d.total_silent_samples,
        fmt_duration(d.total_silent_duration),
        fmt_duration(d.silent_ratio)
    ));

    s.push_str("  <checks>\n");
    for c in &d.checks {
        s.push_str(&format!(
            "    <check name=\"{}\" expected=\"{}\" actual=\"{}\" ok=\"{}\"/>\n",
            xml_escape(&c.name),
            xml_escape(&c.expected),
            xml_escape(&c.actual),
            c.ok
        ));
    }
    s.push_str("  </checks>\n");
    s.push_str("</silence>");
    s
}

fn render_csv(d: &ReportData) -> String {
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!(
        "input,{},wav,{},{},{},{},{},{}",
        csv_escape(&d.path),
        d.codec,
        d.sample_rate,
        d.channels,
        d.frames,
        fmt_duration(d.duration),
        opt_num2_csv(d.sample_peak_dbfs)
    ));
    lines.push(format!(
        "parameters,{},{},{},{}",
        fmt_num2(d.threshold_db),
        format!("{:.6}", d.threshold_amp),
        fmt_num2(d.min_duration),
        d.min_samples
    ));
    for seg in &d.segments {
        let start_t = seg.start as f64 / d.sample_rate as f64;
        let end_t = seg.end as f64 / d.sample_rate as f64;
        let dur_t = (seg.end - seg.start) as f64 / d.sample_rate as f64;
        lines.push(format!(
            "segment,{},{},{},{},{},{}",
            seg.start,
            seg.end,
            fmt_duration(start_t),
            fmt_duration(end_t),
            fmt_duration(dur_t),
            opt_num2_csv(seg.peak)
        ));
    }
    lines.push(format!(
        "summary,{},{},{},{}",
        d.segment_count,
        d.total_silent_samples,
        fmt_duration(d.total_silent_duration),
        fmt_duration(d.silent_ratio)
    ));
    for c in &d.checks {
        lines.push(format!(
            "check,{},{},{},{}",
            csv_escape(&c.name),
            csv_escape(&c.expected),
            csv_escape(&c.actual),
            c.ok
        ));
    }
    lines.push("verified,true".to_string());
    lines.join("\n")
}

// ---------------- run ----------------

fn run(args: &Args) -> R<String> {
    let data = read_input_file(&args.input)?;
    let wav = parse_wav(&data)?;

    let threshold_db = match &args.threshold {
        Some(s) => parse_threshold(s)?,
        None => -60.0,
    };
    let min_duration = match &args.min_duration {
        Some(s) => parse_min_duration(s)?,
        None => 2.0,
    };

    let amp = 10f64.powf(threshold_db / 20.0);
    let min_samples_f = (min_duration * wav.sample_rate as f64).ceil();
    let min_samples: u64 = if min_samples_f >= (u64::MAX as f64) {
        u64::MAX
    } else {
        min_samples_f as u64
    };

    let channels = wav.channels as usize;
    let frames = wav.samples_per_channel_decoded as usize;

    let mut sample_peak = 0.0f64;
    for &v in &wav.samples {
        let a = v.abs();
        if a > sample_peak {
            sample_peak = a;
        }
    }
    let sample_peak_dbfs = amp_to_dbfs(sample_peak);

    let segments1 = scan_primary(&wav.samples, channels, frames, amp, min_samples);
    let segments2 = scan_blockwise(&wav.samples, channels, frames, amp, min_samples);

    let total_silent_samples: u64 = segments1.iter().map(|s| s.1 - s.0).sum();

    let check1 = CheckResult {
        name: "sample_count".to_string(),
        expected: wav.samples_per_channel_header.to_string(),
        actual: wav.samples_per_channel_decoded.to_string(),
        ok: wav.samples_per_channel_header == wav.samples_per_channel_decoded,
    };

    let seg2_match = segments1.len() == segments2.len()
        && segments1
            .iter()
            .zip(segments2.iter())
            .all(|(a, b)| a.0 == b.0 && a.1 == b.1);
    let check2 = CheckResult {
        name: "segments_rescan".to_string(),
        expected: segments1.len().to_string(),
        actual: segments2.len().to_string(),
        ok: seg2_match,
    };

    let consistent = {
        let mut ok = true;
        let mut prev_end = 0u64;
        let mut first = true;
        for &(s, e, _) in &segments1 {
            if !(s < e) {
                ok = false;
                break;
            }
            if e > frames as u64 {
                ok = false;
                break;
            }
            if !first && s < prev_end {
                ok = false;
                break;
            }
            prev_end = e;
            first = false;
        }
        if ok {
            let sum: u64 = segments1.iter().map(|&(s, e, _)| e - s).sum();
            if sum != total_silent_samples {
                ok = false;
            }
        }
        ok
    };
    let check3 = CheckResult {
        name: "segments_consistency".to_string(),
        expected: "consistent".to_string(),
        actual: if consistent {
            "consistent".to_string()
        } else {
            "inconsistent".to_string()
        },
        ok: consistent,
    };

    let checks = vec![check1, check2, check3];
    let all_ok = checks.iter().all(|c| c.ok);
    if !all_ok {
        let failed: Vec<&str> = checks.iter().filter(|c| !c.ok).map(|c| c.name.as_str()).collect();
        return Err(verification_failed(
            "mismatch",
            &format!("verification failed: {}", failed.join(", ")),
        ));
    }

    let segments: Vec<Segment> = segments1
        .iter()
        .map(|&(s, e, peak)| Segment {
            start: s,
            end: e,
            peak: amp_to_dbfs(peak),
        })
        .collect();

    let segment_count = segments.len() as u64;
    let total_silent_duration = total_silent_samples as f64 / wav.sample_rate as f64;
    let silent_ratio = if frames == 0 {
        0.0
    } else {
        total_silent_samples as f64 / frames as f64
    };
    let duration = frames as f64 / wav.sample_rate as f64;

    let report = ReportData {
        path: args.input.clone(),
        codec: wav.codec_name.clone(),
        sample_rate: wav.sample_rate,
        channels: wav.channels,
        frames: frames as u64,
        duration,
        sample_peak_dbfs,
        threshold_db,
        threshold_amp: amp,
        min_duration,
        min_samples,
        segments,
        segment_count,
        total_silent_samples,
        total_silent_duration,
        silent_ratio,
        checks,
    };

    match args.format.as_str() {
        "xml" => Ok(render_xml(&report)),
        "csv" => Ok(render_csv(&report)),
        _ => Ok(render_json(&report)),
    }
}

// ---------------- main ----------------

fn main() {
    let code = real_main();
    let _ = std::io::Write::flush(&mut std::io::stdout());
    std::process::exit(code);
}

fn real_main() -> i32 {
    let mut rec = usage::Usage::start(
        "silence",
        &["--format", "--threshold", "--min-duration"],
    );
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(&raw_args) {
        Some(a) => a,
        None => {
            eprintln!(
                "Usage: silence [--format json|xml|csv] <input.wav> [--threshold <dB>] [--min-duration <seconds>]"
            );
            rec.set_end("usage", None);
            return 2;
        }
    };

    rec.set_files(&[args.input.as_str()]);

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
