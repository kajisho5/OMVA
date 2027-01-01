#![allow(dead_code)]

use std::io::Write;

use omva::math::from_decibels;
use omva::input::Input;
use omva::measure::loudness::{Measurement, Meter};
use omva::measure::wav::{is_rounded, Pcm};
use omva::output::{differs_from, is_free, write_failed, Temporary};
use omva::wav::{self, Wav};
use omva::{PErr, R};

#[path = "component.rs"]
mod component;

pub fn corrupt(code: &str, msg: &str) -> PErr {
    PErr::new("corrupt_file", code, msg)
}
pub fn unsupported(code: &str, msg: &str) -> PErr {
    PErr::new("unsupported_format", code, msg)
}
pub fn io_err(code: &str, msg: &str) -> PErr {
    PErr::new("io_error", code, msg)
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

/// Measures a file, and passes each part of its samples to `visit` as well.
/// Returns how many frames were read.
fn measure(pcm: &Pcm<Input>, mut visit: impl FnMut(&[i32]) -> R<()>) -> R<(Measurement, u64)> {
    let Wav { channels, sample_rate, bits_per_sample, .. } = pcm.wav;
    let mut meter = Meter::new(channels as usize, sample_rate, bits_per_sample);
    let mut count = 0;
    for part in pcm.parts() {
        let part = part?;
        meter.push(&part);
        count += part.len() as u64;
        visit(&part)?;
    }
    Ok((meter.finish(), count / channels as u64))
}

/// The samples of the input times the gain, as they lie in the output (§5.4).
fn stored(samples: &[i32], gain: f64, bits: u16) -> Vec<u8> {
    let full_scale = (1u64 << (bits - 1)) as f64;
    let gained = samples.iter().map(|&x| (x as f64 * gain).round().clamp(-full_scale, full_scale - 1.0) as i32);
    match bits {
        8 => gained.map(|x| (x + 128) as u8).collect(),
        16 => gained.flat_map(|x| (x as i16).to_le_bytes()).collect(),
        24 => gained.flat_map(|x| x.to_le_bytes().into_iter().take(3)).collect(),
        _ => gained.flat_map(i32::to_le_bytes).collect(),
    }
}

/// Counts the samples of the output that are not the input sample of the same
/// frame and channel times the gain (docs/loudness-spec.md §5.2).
fn samples_off_the_gain(input: &[i32], output: &[i32], gain: f64, bits: u16) -> u64 {
    let full_scale = (1u64 << (bits - 1)) as f64;
    let corresponds = |(x, y): (&i32, &i32)| is_rounded((*x as f64 * gain).clamp(-full_scale, full_scale - 1.0), *y);
    let found = input.iter().zip(output).filter(|&pair| corresponds(pair)).count();
    (input.len().max(output.len()) - found) as u64
}

// ---------------- Report rendering ----------------

fn json_checks(checks: &[CheckResult]) -> String {
    let mut s = String::new();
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
    s
}

fn xml_checks(checks: &[CheckResult]) -> String {
    let mut s = String::new();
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
    s
}

fn csv_checks(checks: &[CheckResult]) -> Vec<String> {
    let mut rows = Vec::new();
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
    rows
}

fn render_measure_json(
    input_path: &str,
    wav: &Wav,
    samples_per_channel: u64,
    duration: f64,
    m: &Measurement,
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
    s.push_str(&json_checks(checks));
    s.push_str("}");
    s
}

fn render_measure_xml(
    input_path: &str,
    wav: &Wav,
    samples_per_channel: u64,
    duration: f64,
    m: &Measurement,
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
    s.push_str(&xml_checks(checks));
    s.push_str("</loudness>");
    s
}

fn render_measure_csv(
    input_path: &str,
    wav: &Wav,
    samples_per_channel: u64,
    duration: f64,
    m: &Measurement,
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
    rows.extend(csv_checks(checks));
    rows.join("\n")
}

fn render_measure_report(
    format: &str,
    input_path: &str,
    wav: &Wav,
    samples_per_channel: u64,
    duration: f64,
    m: &Measurement,
    checks: &[CheckResult],
) -> String {
    match format {
        "xml" => render_measure_xml(input_path, wav, samples_per_channel, duration, m, checks),
        "csv" => render_measure_csv(input_path, wav, samples_per_channel, duration, m, checks),
        _ => render_measure_json(input_path, wav, samples_per_channel, duration, m, checks),
    }
}

fn render_normalize_json(
    input_path: &str,
    wav: &Wav,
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
    s.push_str(&json_checks(checks));
    s.push_str("}");
    s
}

fn render_normalize_xml(
    input_path: &str,
    wav: &Wav,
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
    s.push_str(&xml_checks(checks));
    s.push_str("</loudness>");
    s
}

fn render_normalize_csv(
    input_path: &str,
    wav: &Wav,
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
    rows.extend(csv_checks(checks));
    rows.join("\n")
}

fn render_normalize_report(
    format: &str,
    input_path: &str,
    wav: &Wav,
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
        differs_from(output, &[&args.input])?;
        if !args.overwrite {
            is_free(output)?;
        }
    }

    let pcm = Pcm::open(Input::open(&args.input)?, "loudness v0.1")?;
    let wav = &pcm.wav;
    let (measurement, frames) = measure(&pcm, |_| Ok(()))?;
    let samples_per_channel = pcm.frames();
    let duration = samples_per_channel as f64 / wav.sample_rate as f64;

    if frames != samples_per_channel {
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
            &[CheckResult { name: "sample_count".to_string(), expected: samples_per_channel.to_string(), actual: frames.to_string(), ok: true }],
        ));
    }

    let output_path = args.output.as_ref().unwrap();
    let target = target_val.unwrap();

    let gain_db = match measurement.gain_to(target) {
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

    let linear_gain = from_decibels(gain_db);
    let mut temporary = Temporary::create(output_path)?;
    let header = wav::header(wav.sample_rate, wav.channels, wav.bits_per_sample, samples_per_channel);
    temporary.file.write_all(&header).map_err(write_failed)?;
    for part in pcm.parts() {
        temporary.file.write_all(&stored(&part?, linear_gain, wav.bits_per_sample)).map_err(write_failed)?;
    }
    temporary.file.write_all(wav::padding(wav.data.end - wav.data.start)).map_err(write_failed)?;

    let verify_result: R<(Pcm<Input>, Measurement, u64)> = (|| {
        let output = Pcm::written(Input::open(&temporary.path)?, "loudness v0.1")?;
        let mut mismatched = 0;
        let mut inputs = pcm.parts();
        let (m2, _) = measure(&output, |samples| {
            let input = inputs.next().transpose()?.unwrap_or_default();
            mismatched += samples_off_the_gain(&input, samples, linear_gain, wav.bits_per_sample);
            Ok(())
        })?;
        for input in inputs {
            mismatched += input?.len() as u64;
        }
        Ok((output, m2, mismatched))
    })();

    let (output, m2, mismatched) = match verify_result {
        Ok(v) => v,
        Err(_) => {
            return Err(PErr::new(
                "verification_failed",
                "probe_unavailable",
                "unable to re-read or re-measure the written output for verification",
            ));
        }
    };
    let wav2 = &output.wav;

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

    let sc_ok = output.frames() == samples_per_channel;
    checks.push(CheckResult {
        name: "sample_count".to_string(),
        expected: samples_per_channel.to_string(),
        actual: output.frames().to_string(),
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

    // An existing output is replaced only now (§5.4).
    temporary.put_in_place(output_path, args.overwrite)?;
    let size = output.size();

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
    let component = component::Component {
        name: "loudness",
        options: &["--format", "--output", "--target", "--true-peak", "--overwrite"],
        arguments: "[--format json|xml|csv] <input.wav> [--output <out.wav> --target <LUFS> [--true-peak <dBTP>] \
                    [--overwrite]]",
    };
    component::main(
        component,
        parse_args,
        |args| [&args.input].into_iter().chain(&args.output).map(String::as_str).collect(),
        |args| Ok(run(args)? + "\n"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Samples at both ends of the range, and pseudo-random ones up to half of
    /// full scale.
    fn input(bits: u16) -> Vec<i32> {
        let mut seed = 0x1234_5678u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed as i32) >> (33 - bits)
        };
        let full_scale = 1i64 << (bits - 1);
        let ends = [-full_scale as i32, (full_scale - 1) as i32];
        ends.into_iter().chain((0..3998).map(|_| next())).collect()
    }

    /// The output as it is read back.
    fn written(input: &[i32], gain: f64, bits: u16) -> Vec<i32> {
        let samples = stored(input, gain, bits);
        let padding = wav::padding(samples.len() as u64);
        let file = [&wav::header(48000, 1, bits, input.len() as u64)[..], &samples, padding].concat();
        let pcm = Pcm::written(&file[..], "test").unwrap();
        pcm.parts().flat_map(|part| part.unwrap()).collect()
    }

    #[test]
    fn what_the_writer_writes_is_the_input_times_the_gain() {
        for bits in [8, 16, 24, 32] {
            let input = input(bits);
            // Up to 12 dB: some samples pass full scale and are limited.
            for gain in [0.1, 0.7313, 1.0, 1.9371, 4.0] {
                let output = written(&input, gain, bits);
                assert_eq!(output.len(), input.len());
                assert_eq!(samples_off_the_gain(&input, &output, gain, bits), 0, "{bits} bits, gain {gain}");
            }
            for length in [3999, 4000] {
                assert_eq!(written(&input[..length], 1.0, bits), input[..length]);
            }
        }
    }

    #[test]
    fn a_file_with_another_gain_or_swapped_channels_is_not() {
        for bits in [8, 16, 24, 32] {
            let source = input(bits);
            let output = written(&source, 0.7313, bits);
            assert!(samples_off_the_gain(&source, &output, 0.75, bits) > 1000, "{bits} bits");
            let mut swapped = output.clone();
            swapped.chunks_mut(2).for_each(|frame| frame.swap(0, 1));
            assert!(samples_off_the_gain(&source, &swapped, 0.7313, bits) > 3500, "{bits} bits");
        }
    }

    #[test]
    fn each_sample_that_is_not_right_counts() {
        // No two samples are equal, so that every one that moves is wrong.
        let good: Vec<i32> = (0..100).map(|i| 200 * i - 9900).collect();
        let off = |output: &[i32]| samples_off_the_gain(&good, output, 1.0, 16);
        assert_eq!(off(&good), 0);
        assert_eq!(off(&[&[0, 0], &good[..98]].concat()), 100, "one frame late");
        assert_eq!(off(&good[..98]), 2, "the last frame is missing");
        assert_eq!(off(&[&good[..], &[7, 7]].concat()), 2, "one frame more");
        assert_eq!(off(&[]), 100, "no samples at all");
        for step in [-1, 1] {
            let mut one = good.clone();
            one[61] += step;
            assert_eq!(off(&one), 1, "one sample {step} step off");
        }
        assert_eq!(samples_off_the_gain(&good, &good, f64::NAN, 16), 100, "a gain that is not a number");
    }
}
