
use std::fs;
use omva::input::{read_file, Input};
use omva::math::from_decibels;
use omva::measure::keyframes::{self, KeyFrames};
use omva::measure::loudness::{measure, Measurement};
use omva::measure::silence::{amp_to_dbfs, scan_blockwise, scan_primary};
use omva::measure::wav::parse_wav;
use omva::output::{differs_from, is_free, Temporary};
use omva::probe::{self, Report};
use omva::sound::{quantized, Sound};
use omva::{csv_escape, json_escape, read_box, xml_escape, PErr, R};

#[path = "component.rs"]
mod component;

// ===================== Error handling / escaping (family-common) =====================
// ---------------- error type ----------------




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


pub struct CheckResult {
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

// ===================== Keyframes / chapters derivation =====================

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

fn find_box_slice<'a>(buf: &'a [u8], fourcc: &[u8; 4]) -> Option<&'a [u8]> {
    let mut at = 0;
    while let Ok(found) = read_box(buf, at, buf.len()) {
        if &found.typ == fourcc {
            return Some(&buf[found.body_start..found.end]);
        }
        at = found.end;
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
    pub info: Report,
    pub keyframes: Vec<KeyFrames>,
    pub chapters: ChaptersResult,
    pub silence: Section<SilenceData>,
    pub loudness: Section<LoudnessData>,
    pub checks: Vec<CheckResult>,
}

const THRESHOLD_DB: f64 = -60.0;
const MIN_DURATION: f64 = 2.0;

fn threshold_amplitude() -> f64 {
    from_decibels(THRESHOLD_DB)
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


fn kf_track_inline(t: &KeyFrames) -> String {
    match &t.times {
        Ok(times) => {
            format!(
                "{{ \"stream_index\": {}, \"count\": {}, \"times\": [{}] }}",
                t.track,
                times.len(),
                times.join(", ")
            )
        }
        Err(e) => {
            format!(
                "{{ \"stream_index\": {}, \"status\": \"unavailable\", \"code\": \"{}\", \"message\": \"{}\" }}",
                t.track,
                json_escape(&e.code),
                json_escape(&e.message)
            )
        }
    }
}

fn render_keyframes_json(tracks: &[KeyFrames]) -> String {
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
    let (streams, format) = (d.info.json_streams("    "), probe::json(&d.info.format.fields(), "    "));
    out.push_str(&format!("  \"info\": {{\n    \"streams\": {streams},\n    \"format\": {format}\n  }},\n"));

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
    if d.info.streams.is_empty() {
        s.push_str("    <streams/>\n");
    } else {
        s.push_str("    <streams>\n");
        for stream in &d.info.streams {
            s.push_str(&format!("      <stream{}/>\n", probe::xml(&stream.fields())));
        }
        s.push_str("    </streams>\n");
    }
    s.push_str(&format!("    <format{}/>\n", probe::xml(&d.info.format.fields())));
    s.push_str("  </info>\n");

    if d.keyframes.is_empty() {
        s.push_str("  <keyframes status=\"ok\"/>\n");
    } else {
        s.push_str("  <keyframes status=\"ok\">\n");
        for t in &d.keyframes {
            match &t.times {
                Ok(times) => {
                    s.push_str(&format!("    <track stream_index=\"{}\" count=\"{}\">\n", t.track, times.len()));
                    for time in times {
                        s.push_str(&format!("      <time>{time}</time>\n"));
                    }
                    s.push_str("    </track>\n");
                }
                Err(e) => {
                    s.push_str(&format!(
                        "    <track stream_index=\"{}\" status=\"unavailable\" code=\"{}\" message=\"{}\"/>\n",
                        t.track, xml_escape(&e.code), xml_escape(&e.message)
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

    rows.extend(d.info.streams.iter().map(|s| format!("stream{}", probe::csv(&s.fields()))));
    rows.push(format!("format{}", probe::csv(&d.info.format.fields())));

    for t in &d.keyframes {
        match &t.times {
            Ok(times) => {
                rows.extend(times.iter().enumerate().map(|(i, time)| format!("keyframe,{},{i},{time}", t.track)));
            }
            Err(e) => {
                rows.push(format!(
                    "unavailable,keyframes[{}],{},{}",
                    t.track,
                    csv_escape(&e.code),
                    csv_escape(&e.message)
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

/// The samples that decode writes for this file, and how many it should have.
struct Samples {
    interleaved: Vec<f64>,
    sample_rate: u32,
    channels: usize,
    /// Per channel.
    count: u64,
    expected: u64,
}

/// The sound of the first audio track, as decode writes it with 16 bits.
fn decode(path: &str) -> R<Samples> {
    let sound = Sound::open(path, 1)?;
    sound.check_times()?;
    let mut interleaved = Vec::new();
    sound.decode(|block| {
        let frames = 0..block[0].len();
        interleaved.extend(frames.flat_map(|i| block.iter().map(move |channel| quantized(channel[i]) as f64 / 32768.0)));
        Ok(())
    })?;
    let channels = sound.channels;
    let count = (interleaved.len() / channels) as u64;
    Ok(Samples { interleaved, sample_rate: sound.sample_rate, channels, count, expected: sound.samples })
}

type AudioSections = (Section<SilenceData>, Section<LoudnessData>, Vec<CheckResult>);

fn audio_sections(path: &str, info: &Report) -> R<AudioSections> {
    let unavailable = |code: &str, message: String| -> R<AudioSections> {
        Ok((
            Section::Unavailable { code: code.to_string(), message: message.clone() },
            Section::Unavailable { code: code.to_string(), message },
            vec![],
        ))
    };

    let audio_stream = info.streams.iter().find(|s| s.codec_type == "audio");
    let stream = match audio_stream {
        None => return unavailable("no_audio_track", "input has no audio stream".to_string()),
        Some(s) => s,
    };
    let stream_index = stream.index;

    let samples = match info.format.format_name {
        "wav" => {
            let codec_name = stream.codec_name.as_str();
            if !matches!(codec_name, "pcm_s16le" | "pcm_s24le" | "pcm_s32le" | "pcm_u8") {
                return unavailable("unsupported_format", format!("unsupported wav codec for measurement: {}", codec_name));
            }
            read_file(path).and_then(|data| parse_wav(&data, "analyze")).map(|w| Samples {
                interleaved: w.samples,
                sample_rate: w.sample_rate,
                channels: w.channels as usize,
                count: w.samples_per_channel_decoded,
                expected: w.samples_per_channel_header,
            })
        }
        _ => decode(path),
    };
    let Samples { interleaved: samples, sample_rate, channels, count: frames, expected } = match samples {
        Ok(samples) => samples,
        // The file can no longer be read. That says nothing about its sound.
        Err(e) if e.category == "io_error" => return Err(e),
        Err(e) => return unavailable(&e.code, e.message),
    };

    let check1 = CheckResult {
        name: "audio_sample_count".to_string(),
        expected: expected.to_string(),
        actual: frames.to_string(),
        ok: expected == frames,
    };

    let amp = from_decibels(-60.0);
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

    Ok((Section::Ok(silence_data), Section::Ok(loudness_data), vec![check1, check2]))
}


fn run(args: &Args) -> R<String> {
    if let Some(out) = &args.output {
        differs_from(out, &[&args.input])?;
        if !args.overwrite {
            is_free(out)?;
        }
    }

    let (info, movie) = probe::open(Input::open(&args.input)?)?;
    let (silence, loudness, mut checks) = audio_sections(&args.input, &info)?;
    let (mut keyframes, mut chapters) = (Vec::new(), ChaptersResult::Ok(Vec::new()));
    if let Some(movie) = &movie {
        let map = keyframes::map(movie);
        if !map.tracks.is_empty() {
            let [expected, actual] = map.counts.map(|count| count.to_string());
            checks.push(CheckResult { name: "keyframes_rescan".to_string(), expected, actual, ok: map.is_right });
        }
        keyframes = map.tracks;
        chapters = derive_chapters(&movie.moov, info.format.duration);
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
        info,
        keyframes,
        chapters,
        silence,
        loudness,
        checks,
    };
    let mut report = render_report(&report_data, &args.format);
    if !report.ends_with('\n') {
        report.push('\n');
    }
    let Some(out) = &args.output else { return Ok(report) };

    // The output path is not touched until the file has been read back (spec
    // §2.1 / §14).
    let temporary = Temporary::containing(out, report.as_bytes())?;
    match fs::read(&temporary.path) {
        Ok(bytes) if bytes == report.as_bytes() => temporary.put_in_place(out, args.overwrite)?,
        Ok(_) => return Err(verification_failed("mismatch", "the written report differs when it is read back")),
        Err(e) => {
            return Err(verification_failed("probe_unavailable", &format!("failed to read the written report back: {e}")));
        }
    }
    Ok(String::new())
}

fn main() {
    let component = component::Component {
        name: "analyze",
        options: &["--format", "--output", "--overwrite"],
        arguments: "[--format json|xml|csv] [--output <path>] [--overwrite] <file>",
    };
    component::main(
        component,
        parse_args,
        |args| [&args.input].into_iter().chain(&args.output).map(String::as_str).collect(),
        run,
    )
}
