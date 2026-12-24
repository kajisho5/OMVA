
use std::fs;
use std::path::Path;
use omva::input::Input;
use omva::math::from_decibels;
use omva::measure::loudness::{measure, Measurement};
use omva::measure::silence::{amp_to_dbfs, scan_blockwise, scan_primary};
use omva::measure::wav::parse_wav;
use omva::probe::{self, Report};
use omva::sound::{quantized, Sound};
use omva::{csv_escape, json_escape, xml_escape, PErr, R};

#[path = "usage.rs"]
mod usage;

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


fn err_json_spaced(e: &PErr) -> String {
    let details = e.details.as_ref().map(|d| format!(", \"details\": {d}")).unwrap_or_default();
    format!(
        "{{\"error\": {{\"code\": \"{}\", \"category\": \"{}\", \"message\": \"{}\"{details}}}}}",
        json_escape(&e.code),
        json_escape(&e.category),
        json_escape(&e.message)
    )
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

/// Lenient box scan used for partial/best-effort inspection: unlike
/// `omva::parse_boxes`, this never errors — it stops at the first
/// malformed box and returns whatever boxes were parsed so far. Kept
/// local and distinctly named; it is not a duplicate of `parse_boxes`.
fn parse_boxes_lenient(data: &[u8], start: usize, end: usize) -> Vec<(String, usize, usize)> {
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
    for (t, cs, ce) in parse_boxes_lenient(data, start, end) {
        if t == name {
            return Some((cs, ce));
        }
    }
    None
}

fn find_all_boxes(data: &[u8], start: usize, end: usize, name: &str) -> Vec<(usize, usize)> {
    parse_boxes_lenient(data, start, end)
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

pub fn derive_keyframes(data: &[u8]) -> Vec<KfTrack> {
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
    for (t, cs, ce) in parse_boxes_lenient(data, start, end) {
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

pub fn derive_keyframes_rescan(data: &[u8]) -> Vec<KfTrack> {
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
    pub info: Report,
    pub keyframes: Vec<KfTrack>,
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

    rows.extend(d.info.streams.iter().map(|s| format!("stream{}", probe::csv(&s.fields()))));
    rows.push(format!("format{}", probe::csv(&d.info.format.fields())));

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

fn paths_equal(a: &str, b: &str) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(pa), Ok(pb)) => pa == pb,
        _ => a == b,
    }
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

fn audio_sections(path: &str, data: &[u8], info: &Report) -> (Section<SilenceData>, Section<LoudnessData>, Vec<CheckResult>) {
    let unavailable = |code: &str, message: String| -> (Section<SilenceData>, Section<LoudnessData>, Vec<CheckResult>) {
        (
            Section::Unavailable { code: code.to_string(), message: message.clone() },
            Section::Unavailable { code: code.to_string(), message },
            vec![],
        )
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
            parse_wav(data, "analyze").map(|w| Samples {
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

    let input = Input::open(&args.input)?;
    let data = input.read_all()?;
    let info = probe::read(input)?;
    let is_movie = !matches!(info.format.format_name, "wav" | "mp3");

    let (keyframes, chapters) = if is_movie {
        (derive_keyframes(&data), derive_chapters(&data, info.format.duration))
    } else {
        (Vec::new(), ChaptersResult::Ok(Vec::new()))
    };

    let (silence, loudness, mut checks) = audio_sections(&args.input, &data, &info);

    if is_movie && info.streams.iter().any(|s| s.codec_type == "video") {
        let rescan = derive_keyframes_rescan(&data);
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
        info,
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
