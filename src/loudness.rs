#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};

use omva::measure::loudness::{measure, Measurement};
use omva::measure::wav::{mismatched_samples, parse_wav, WavInfo};
use omva::{PErr, R};

#[path = "usage.rs"]
mod usage;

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

/// Counts the samples of the written WAV that are not the input sample of the
/// same frame and channel times the gain (docs/loudness-spec.md §5.2).
fn samples_off_the_gain(file: &[u8], input: &WavInfo, linear_gain: f64) -> R<u64> {
    let channels = input.channels as usize;
    let full_scale = 2f64.powi(input.bits_per_sample as i32 - 1);
    mismatched_samples(file, "loudness v0.1", input.samples.len() / channels, channels, |frame, channel| {
        let gained = input.samples[frame * channels + channel] * linear_gain;
        (gained * full_scale).clamp(-full_scale, full_scale - 1.0)
    })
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
    let wav = parse_wav(&data, "loudness v0.1")?;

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

    let verify_result: R<(WavInfo, Measurement, u64)> = (|| {
        let data2 = fs::read(&tmp_path)
            .map_err(|e| io_err("io_error", &format!("failed to read temp file: {}", e)))?;
        let wav2 = parse_wav(&data2, "loudness v0.1")?;
        let m2 = measure(&wav2.samples, wav2.channels as usize, wav2.sample_rate);
        let mismatched = samples_off_the_gain(&data2, &wav, linear_gain)?;
        Ok((wav2, m2, mismatched))
    })();

    let (wav2, m2, mismatched) = match verify_result {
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

    checks.push(CheckResult {
        name: "mismatched_samples".to_string(),
        expected: "0".to_string(),
        actual: mismatched.to_string(),
        ok: mismatched == 0,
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

    /// An input of the given format with a sample at both ends of the range,
    /// and pseudo-random ones up to half of full scale.
    fn input(bits: u16, channels: u16) -> WavInfo {
        let mut seed = 0x1234_5678u32;
        let mut samples: Vec<f64> = (0..4000)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let steps = 2f64.powi(bits as i32 - 1);
                ((seed as f64 / u32::MAX as f64 - 0.5) * steps).round() / steps
            })
            .collect();
        samples[0] = -1.0;
        samples[1] = 1.0 - 2f64.powi(1 - bits as i32);
        WavInfo {
            audio_format: 1,
            bits_per_sample: bits,
            channels,
            sample_rate: 48000,
            block_align: channels * (bits / 8),
            codec_name: String::new(),
            samples_per_channel_decoded: 4000 / channels as u64,
            samples_per_channel_header: 4000 / channels as u64,
            samples,
        }
    }

    fn written(name: &str, input: &WavInfo, gain: f64) -> Vec<u8> {
        let path = std::env::temp_dir().join(format!("omva-loudness-{}-{}.wav", name, std::process::id()));
        let path = path.to_str().unwrap();
        let gained: Vec<f64> = input.samples.iter().map(|&x| x * gain).collect();
        write_wav(path, &gained, input.channels, input.sample_rate, input.bits_per_sample).unwrap();
        let file = fs::read(path).unwrap();
        fs::remove_file(path).unwrap();
        file
    }

    #[test]
    fn what_the_writer_writes_is_the_input_times_the_gain() {
        for bits in [8, 16, 24, 32] {
            for channels in [1, 2] {
                let input = input(bits, channels);
                // Up to 12 dB: some samples pass full scale and are limited.
                for gain in [0.1, 0.7313, 1.0, 1.9371, 4.0] {
                    let file = written("same", &input, gain);
                    let n = samples_off_the_gain(&file, &input, gain).unwrap();
                    assert_eq!(n, 0, "{bits} bits, {channels} channels, gain {gain}");
                }
            }
        }
    }

    #[test]
    fn a_file_with_another_gain_or_swapped_channels_is_not() {
        for bits in [8, 16, 24, 32] {
            let source = input(bits, 2);
            let file = written("other", &source, 0.7313);
            assert!(samples_off_the_gain(&file, &source, 0.75).unwrap() > 1000, "{bits} bits");

            let mut swapped = input(bits, 2);
            swapped.samples.chunks_mut(2).for_each(|f| f.swap(0, 1));
            let file = written("other", &swapped, 0.7313);
            assert!(samples_off_the_gain(&file, &source, 0.7313).unwrap() > 3500, "{bits} bits");
        }
    }
}
