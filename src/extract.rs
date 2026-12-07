#![allow(dead_code)]

use std::env;
use std::fmt::Write as FmtWrite;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "usage.rs"]
mod usage;

// ===================== Error handling =====================

struct PErr {
    code: String,
    category: String,
    message: String,
    details: Option<String>,
}

impl PErr {
    fn new(category: &str, code: &str, message: impl Into<String>) -> Self {
        PErr {
            code: code.to_string(),
            category: category.to_string(),
            message: message.into(),
            details: None,
        }
    }

    fn with_details(category: &str, code: &str, message: impl Into<String>, details: String) -> Self {
        PErr {
            code: code.to_string(),
            category: category.to_string(),
            message: message.into(),
            details: Some(details),
        }
    }
}

type R<T> = Result<T, PErr>;

fn corrupt(code: &str, msg: impl Into<String>) -> PErr {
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
    match &e.details {
        Some(det) => format!(
            "{{\"error\":{{\"code\":\"{}\",\"category\":\"{}\",\"message\":\"{}\",\"details\":{}}}}}",
            json_escape(&e.code), json_escape(&e.category), json_escape(&e.message), det
        ),
        None => format!(
            "{{\"error\":{{\"code\":\"{}\",\"category\":\"{}\",\"message\":\"{}\"}}}}",
            json_escape(&e.code), json_escape(&e.category), json_escape(&e.message)
        ),
    }
}

// ===================== Fast single-pass verification support =====================

struct SampleDigester {
    h1: u64,
    h2: u64,
    samples: u64,
    bytes: u64,
    framed_len: u64,
    staging: [u8; 8],
    staging_len: usize,
}

impl SampleDigester {
    const PRIME: u64 = 0x100000001b3;

    fn new() -> Self {
        SampleDigester {
            h1: 0xcbf29ce484222325,
            h2: 0x84222325cbf29ce4,
            samples: 0,
            bytes: 0,
            framed_len: 0,
            staging: [0u8; 8],
            staging_len: 0,
        }
    }

    fn mix(&mut self, w: u64) {
        self.h1 = (self.h1 ^ w).wrapping_mul(Self::PRIME);
        let w2 = w.rotate_left(23) ^ 0x9e3779b97f4a7c15;
        self.h2 = (self.h2 ^ w2).wrapping_mul(0xff51afd7ed558ccd);
    }

    fn update(&mut self, data: &[u8]) {
        self.framed_len += data.len() as u64;
        let mut idx = 0;
        while idx < data.len() {
            let take = (8 - self.staging_len).min(data.len() - idx);
            self.staging[self.staging_len..self.staging_len + take]
                .copy_from_slice(&data[idx..idx + take]);
            self.staging_len += take;
            idx += take;
            if self.staging_len == 8 {
                let w = u64::from_le_bytes(self.staging);
                self.mix(w);
                self.staging_len = 0;
            }
        }
    }

    fn add_sample(&mut self, bytes: &[u8]) {
        self.samples += 1;
        self.bytes += bytes.len() as u64;
        self.update(&(bytes.len() as u32).to_be_bytes());
        self.update(bytes);
    }

    fn samples(&self) -> u64 {
        self.samples
    }

    fn bytes(&self) -> u64 {
        self.bytes
    }

    fn finish(mut self) -> (String, u64, u64) {
        let tail_len = self.staging_len as u64;
        let mut tail = [0u8; 8];
        tail[..self.staging_len].copy_from_slice(&self.staging[..self.staging_len]);
        let mut w = u64::from_le_bytes(tail);
        w ^= (self.framed_len << 8) | tail_len;
        self.mix(w);

        self.h1 = (self.h1 ^ self.framed_len).wrapping_mul(Self::PRIME);
        self.h2 = (self.h2 ^ self.framed_len).wrapping_mul(0xff51afd7ed558ccd);

        let hex = format!("{:016x}{:016x}", self.h1, self.h2);
        (hex, self.samples, self.bytes)
    }
}

fn parse_time_header(d: &[u8], cs: usize, ce: usize) -> R<(u64, u64)> {
    if cs >= ce { return Err(corrupt("truncated", "header too small")); }
    let version = d[cs];
    if version == 1 {
        if cs + 32 > ce { return Err(corrupt("truncated", "v1 time header truncated")); }
        let ts = ru32(d, cs + 20)? as u64;
        let dur = ru64(d, cs + 24)?;
        Ok((ts, dur))
    } else {
        if cs + 20 > ce { return Err(corrupt("truncated", "v0 time header truncated")); }
        let ts = ru32(d, cs + 12)? as u64;
        let dur = ru32(d, cs + 16)? as u64;
        Ok((ts, dur))
    }
}
fn parse_elst(d: &[u8], cs: usize, ce: usize) -> R<u64> {
    if cs + 8 > ce { return Err(corrupt("truncated", "elst truncated")); }
    let version = d[cs];
    let count = ru32(d, cs + 4)?;
    let mut pos = cs + 8;
    let mut total: u64 = 0;
    for _ in 0..count {
        if version == 1 {
            if pos + 20 > ce { return Err(corrupt("truncated", "elst entries truncated")); }
            let seg_dur = ru64(d, pos)?;
            let media_time = ru64(d, pos + 8)? as i64;
            if media_time >= 0 { total += seg_dur; }
            pos += 20;
        } else {
            if pos + 12 > ce { return Err(corrupt("truncated", "elst entries truncated")); }
            let seg_dur = ru32(d, pos)? as u64;
            let media_time = ru32(d, pos + 4)? as i32;
            if media_time >= 0 { total += seg_dur; }
            pos += 12;
        }
    }
    Ok(total)
}
fn parse_tkhd(d: &[u8], cs: usize, ce: usize) -> R<(u32, u32)> {
    if cs >= ce { return Err(corrupt("truncated", "tkhd too small")); }
    let version = d[cs];
    let width_off = if version == 1 { 88 } else { 76 };
    if cs + width_off + 8 > ce { return Err(corrupt("truncated", "tkhd truncated")); }
    let w = ru32(d, cs + width_off)? >> 16;
    let h = ru32(d, cs + width_off + 4)? >> 16;
    Ok((w, h))
}
fn parse_video_entry_dims(d: &[u8], es: usize, ee: usize) -> Option<(u32, u32)> {
    if es + 36 > ee { return None; }
    let w = ru16(d, es + 32).ok()? as u32;
    let h = ru16(d, es + 34).ok()? as u32;
    Some((w, h))
}
fn parse_audio_entry(d: &[u8], es: usize, ee: usize) -> Option<(u32, u32)> {
    let version = ru16(d, es + 16).ok()?;
    if version == 2 {
        if es + 54 > ee { return None; }
        let bytes: [u8; 8] = d[es + 42..es + 50].try_into().ok()?;
        let rate = f64::from_be_bytes(bytes);
        if !(rate > 0.0) || rate > u32::MAX as f64 { return None; }
        let ch = ru32(d, es + 50).ok()?;
        Some((ch, rate as u32))
    } else {
        if es + 36 > ee { return None; }
        let ch = ru16(d, es + 24).ok()? as u32;
        let sr = ru32(d, es + 32).ok()? >> 16;
        Some((ch, sr))
    }
}

fn read_stss_list(d: &[u8], cs: usize, ce: usize) -> R<Vec<u32>> {
    if cs + 8 > ce { return Err(corrupt("truncated", "stss truncated")); }
    let count = ru32(d, cs + 4)?;
    let mut out = Vec::with_capacity(count as usize);
    let mut pos = cs + 8;
    for _ in 0..count {
        if pos + 4 > ce { return Err(corrupt("truncated", "stss entries truncated")); }
        out.push(ru32(d, pos)?);
        pos += 4;
    }
    Ok(out)
}

fn stts_duration_units(d: &[u8], cs: usize, ce: usize) -> Option<u64> {
    if cs + 8 > ce { return None; }
    let count = ru32(d, cs + 4).ok()?;
    let mut pos = cs + 8;
    let mut total: u64 = 0;
    for _ in 0..count {
        if pos + 8 > ce { return None; }
        let c = ru32(d, pos).ok()? as u64;
        let delta = ru32(d, pos + 4).ok()? as u64;
        total = total.checked_add(c.checked_mul(delta)?)?;
        pos += 8;
    }
    Some(total)
}

struct LightTrack {
    sizes: Vec<u32>,
    stss: Option<Vec<u32>>,
}

struct LightOutput {
    doc: ProbeDoc,
    tracks: Vec<LightTrack>,
    faststart: bool,
    mdat_payload_bytes: u64,
    file_size: u64,
}

fn inspect_output_light(path: &str) -> R<LightOutput> {
    use std::io::{Read, Seek, SeekFrom};

    let file_size = fs::metadata(path).map_err(|e| io_err(&e, path))?.len();
    let mut f = fs::File::open(path).map_err(|e| io_err(&e, path))?;

    let mut pos: u64 = 0;
    let mut moov_start: Option<u64> = None;
    let mut moov_size: Option<u64> = None;
    let mut first_mdat_start: Option<u64> = None;
    let mut mdat_payload_bytes: u64 = 0;

    while pos < file_size {
        if pos + 8 > file_size {
            return Err(corrupt("truncated", "box runs past end of file"));
        }
        f.seek(SeekFrom::Start(pos)).map_err(|e| io_err(&e, path))?;
        let mut hdr = [0u8; 8];
        f.read_exact(&mut hdr).map_err(|e| io_err(&e, path))?;
        let size32 = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
        let typ: [u8; 4] = [hdr[4], hdr[5], hdr[6], hdr[7]];
        let (header_size, box_size): (u64, u64) = if size32 == 1 {
            if pos + 16 > file_size {
                return Err(corrupt("truncated", "box runs past end of file"));
            }
            let mut ext = [0u8; 8];
            f.read_exact(&mut ext).map_err(|e| io_err(&e, path))?;
            let large = u64::from_be_bytes(ext);
            (16u64, large)
        } else if size32 == 0 {
            (8u64, file_size - pos)
        } else {
            (8u64, size32 as u64)
        };

        if box_size < header_size || pos + box_size > file_size {
            return Err(corrupt("truncated", "box runs past end of file"));
        }

        if &typ == b"moov" && moov_start.is_none() {
            moov_start = Some(pos);
            moov_size = Some(box_size);
        }
        if &typ == b"mdat" {
            if first_mdat_start.is_none() {
                first_mdat_start = Some(pos);
            }
            mdat_payload_bytes += box_size - header_size;
        }

        pos += box_size;
    }

    if pos != file_size {
        return Err(corrupt("truncated", "box runs past end of file"));
    }

    let moov_start = moov_start.ok_or_else(|| corrupt("missing_required_box", "moov box not found"))?;
    let moov_size = moov_size.unwrap();
    if moov_size > 1024u64 * 1024 * 1024 {
        return Err(corrupt("truncated", "moov box too large"));
    }

    let faststart = match first_mdat_start {
        Some(mdat_pos) => moov_start < mdat_pos,
        None => false,
    };

    f.seek(SeekFrom::Start(moov_start)).map_err(|e| io_err(&e, path))?;
    let mut m = vec![0u8; moov_size as usize];
    f.read_exact(&mut m).map_err(|e| io_err(&e, path))?;

    let top = parse_boxes_full(&m, 0, m.len())?;
    let moov = find_child(&top, b"moov")
        .ok_or_else(|| corrupt("missing_required_box", "moov box not found"))?;
    let moov_children = parse_boxes_full(&m, moov.body_start, moov.end)?;

    let mut movie_ts: u64 = 0;
    let mut format_duration: Option<f64> = None;
    if let Some(mvhd) = find_child(&moov_children, b"mvhd") {
        if let Ok((ts, dur)) = parse_time_header(&m, mvhd.body_start, mvhd.end) {
            movie_ts = ts;
            format_duration = if ts > 0 && dur > 0 { Some(dur as f64 / ts as f64) } else { None };
        }
    }

    let mut streams: Vec<ProbeStream> = Vec::new();
    let mut tracks: Vec<LightTrack> = Vec::new();
    let mut longest_duration: f64 = 0.0;

    for trak in moov_children.iter().filter(|b| &b.typ == b"trak") {
        let trak_children = parse_boxes_full(&m, trak.body_start, trak.end)?;
        let mdia = find_child(&trak_children, b"mdia")
            .ok_or_else(|| corrupt("missing_required_box", "mdia box not found"))?;
        let mdia_children = parse_boxes_full(&m, mdia.body_start, mdia.end)?;
        let hdlr_box = find_child(&mdia_children, b"hdlr")
            .ok_or_else(|| corrupt("missing_required_box", "hdlr box not found"))?;
        let handler = parse_hdlr(&m, hdlr_box.body_start, hdlr_box.end)?;

        let codec_type = match &handler {
            b"vide" => "video",
            b"soun" => "audio",
            b"text" | b"subt" | b"sbtl" => "subtitle",
            _ => "data",
        };

        let mdhd = find_child(&mdia_children, b"mdhd")
            .ok_or_else(|| corrupt("missing_required_box", "mdhd box not found"))?;
        let (mdhd_ts, mdhd_dur) = parse_time_header(&m, mdhd.body_start, mdhd.end)?;
        let track_duration = if mdhd_ts > 0 { Some(mdhd_dur as f64 / mdhd_ts as f64) } else { None };

        let minf = find_child(&mdia_children, b"minf")
            .ok_or_else(|| corrupt("missing_required_box", "minf box not found"))?;
        let minf_children = parse_boxes_full(&m, minf.body_start, minf.end)?;
        let stbl = find_child(&minf_children, b"stbl")
            .ok_or_else(|| corrupt("missing_required_box", "stbl box not found"))?;
        let stbl_children = parse_boxes_full(&m, stbl.body_start, stbl.end)?;

        let mut codec_name = "unknown".to_string();
        let mut width: Option<i64> = None;
        let mut height: Option<i64> = None;
        let mut sample_rate: Option<i64> = None;
        let mut channels: Option<i64> = None;

        if let Some(stsd) = find_child(&stbl_children, b"stsd") {
            if let Ok((es, ee, fourcc)) = parse_stsd_first_entry(&m, stsd.body_start, stsd.end) {
                let f = fourcc_to_string(&fourcc);
                if codec_type == "video" {
                    codec_name = map_video_codec(&f);
                    if let Some((w, h)) = parse_video_entry_dims(&m, es, ee) {
                        width = Some(w as i64);
                        height = Some(h as i64);
                    }
                } else if codec_type == "audio" {
                    codec_name = map_audio_codec(&f);
                    if let Some((ch, sr)) = parse_audio_entry(&m, es, ee) {
                        channels = Some(ch as i64);
                        sample_rate = Some(sr as i64);
                    }
                    if f == "mp4a" {
                        if let Some(obj) = find_esds_object_type(&m[es..ee]) {
                            codec_name = match obj {
                                0x40 => "aac".to_string(),
                                0x6B | 0x69 => "mp3".to_string(),
                                _ => codec_name,
                            };
                        }
                    }
                } else {
                    codec_name = f;
                }
            }
        }

        if codec_type == "video" {
            if let Some(tkhd) = find_child(&trak_children, b"tkhd") {
                if let Ok((w, h)) = parse_tkhd(&m, tkhd.body_start, tkhd.end) {
                    if w > 0 && h > 0 {
                        width = Some(w as i64);
                        height = Some(h as i64);
                    }
                }
            }
        }

        let mut sample_duration = track_duration;
        if let Some(stts) = find_child(&stbl_children, b"stts") {
            if let Some(units) = stts_duration_units(&m, stts.body_start, stts.end) {
                if mdhd_ts > 0 {
                    sample_duration = Some(units as f64 / mdhd_ts as f64);
                }
            }
        }

        let mut reported_duration = sample_duration;
        if let Some(edts) = find_child(&trak_children, b"edts") {
            let edts_children = parse_boxes_full(&m, edts.body_start, edts.end)?;
            if let Some(elst) = find_child(&edts_children, b"elst") {
                if let Ok(sum) = parse_elst(&m, elst.body_start, elst.end) {
                    if sum > 0 && movie_ts > 0 {
                        reported_duration = Some(sum as f64 / movie_ts as f64);
                    }
                }
            }
        }

        let stsz = find_child(&stbl_children, b"stsz")
            .ok_or_else(|| corrupt("missing_required_box", "stsz box not found"))?;
        let sizes = read_stsz_sizes(&m, stsz.body_start, stsz.end)?;

        let stss = match find_child(&stbl_children, b"stss") {
            Some(b) => Some(read_stss_list(&m, b.body_start, b.end)?),
            None => None,
        };

        if let Some(d) = reported_duration {
            if d > longest_duration {
                longest_duration = d;
            }
        }

        streams.push(ProbeStream {
            codec_type: Some(codec_type.to_string()),
            codec_name: Some(codec_name),
            width,
            height,
            sample_rate,
            channels,
            duration: reported_duration,
        });
        tracks.push(LightTrack { sizes, stss });
    }

    if (format_duration.is_none() || format_duration == Some(0.0)) && longest_duration > 0.0 {
        format_duration = Some(longest_duration);
    }

    let doc = ProbeDoc {
        streams,
        format: ProbeFormat {
            format_name: Some("mov,mp4,m4a,3gp,3g2,mj2".to_string()),
            duration: format_duration,
        },
    };

    Ok(LightOutput {
        doc,
        tracks,
        faststart,
        mdat_payload_bytes,
        file_size,
    })
}

struct TrackSummaryInfo {
    index: usize,
    handler: String,
    codec_type: String,
    codec_name: String,
}

fn scan_track_summaries(d: &[u8]) -> Option<Vec<TrackSummaryInfo>> {
    let top = parse_boxes_full(d, 0, d.len()).ok()?;
    let moov = find_child(&top, b"moov")?;
    let moov_children = parse_boxes_full(d, moov.body_start, moov.end).ok()?;

    let mut list = Vec::new();
    let mut index = 0usize;
    for trak in moov_children.iter().filter(|b| &b.typ == b"trak") {
        let trak_children = parse_boxes_full(d, trak.body_start, trak.end).ok()?;
        let mdia = find_child(&trak_children, b"mdia")?;
        let mdia_children = parse_boxes_full(d, mdia.body_start, mdia.end).ok()?;
        let hdlr = find_child(&mdia_children, b"hdlr")?;
        let handler = parse_hdlr(d, hdlr.body_start, hdlr.end).ok()?;

        let codec_type = match &handler {
            b"vide" => "video",
            b"soun" => "audio",
            b"text" | b"subt" | b"sbtl" => "subtitle",
            _ => "data",
        };

        let mut codec_name = "unknown".to_string();
        if let Some(minf) = find_child(&mdia_children, b"minf") {
            if let Ok(minf_children) = parse_boxes_full(d, minf.body_start, minf.end) {
                if let Some(stbl) = find_child(&minf_children, b"stbl") {
                    if let Ok(stbl_children) = parse_boxes_full(d, stbl.body_start, stbl.end) {
                        if let Some(stsd) = find_child(&stbl_children, b"stsd") {
                            if let Ok((entry_body_start, entry_body_end, fourcc)) =
                                parse_stsd_first_entry(d, stsd.body_start, stsd.end)
                            {
                                let f = fourcc_to_string(&fourcc);
                                codec_name = match codec_type {
                                    "video" => map_video_codec(&f),
                                    "audio" => {
                                        if &fourcc == b"mp4a" {
                                            if let Some(obj) = find_esds_object_type(
                                                &d[entry_body_start..entry_body_end],
                                            ) {
                                                match obj {
                                                    0x40 => "aac".to_string(),
                                                    0x6B | 0x69 => "mp3".to_string(),
                                                    _ => map_audio_codec(&f),
                                                }
                                            } else {
                                                map_audio_codec(&f)
                                            }
                                        } else {
                                            map_audio_codec(&f)
                                        }
                                    }
                                    _ => f,
                                };
                            }
                        }
                    }
                }
            }
        }

        list.push(TrackSummaryInfo {
            index,
            handler: String::from_utf8_lossy(&handler).into_owned(),
            codec_type: codec_type.to_string(),
            codec_name,
        });
        index += 1;
    }

    Some(list)
}

fn track_list_details_json(list: &[TrackSummaryInfo]) -> String {
    let mut s = String::from("{\"tracks\":[");
    for (i, t) in list.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&format!(
            "{{\"index\":{},\"handler\":\"{}\",\"codec_type\":\"{}\",\"codec_name\":\"{}\"}}",
            t.index,
            json_escape(&t.handler),
            json_escape(&t.codec_type),
            json_escape(&t.codec_name)
        ));
    }
    s.push_str("]}");
    s
}

fn unsupported_track_error(d: &[u8], track_index: usize, handler: &[u8; 4]) -> PErr {
    let msg = format!(
        "track {} has unsupported handler type '{}'",
        track_index,
        String::from_utf8_lossy(handler)
    );
    match scan_track_summaries(d) {
        Some(list) => PErr::with_details(
            "unsupported_format",
            "unsupported_track_type",
            msg,
            track_list_details_json(&list),
        ),
        None => PErr::new("unsupported_format", "unsupported_track_type", msg),
    }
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

// ===================== Track model =====================

struct TrackMeta {
    codec_type: String,
    codec_name: String,
    chunks: Vec<Vec<(u64, u32)>>,
    mdhd_timescale: u32,
    mdhd_duration: u64,
    channels: Option<u32>,
    sample_rate: Option<u32>,
}

struct TrakTemplate {
    trak_children: Vec<BoxFull>,
    mdia_children: Vec<BoxFull>,
    minf_children: Vec<BoxFull>,
    stbl_children: Vec<BoxFull>,
}

struct InputParsed {
    ftyp_raw: Option<Vec<u8>>,
    moov_children: Vec<BoxFull>,
    templates: Vec<TrakTemplate>,
    track_metas: Vec<TrackMeta>,
    mvhd_timescale: u32,
    mvhd_duration: u64,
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

fn parse_input(d: &[u8]) -> R<InputParsed> {
    if !looks_like_mp4(d) {
        return Err(unsupported());
    }
    let top = parse_boxes_full(d, 0, d.len())?;
    let ftyp_raw = find_child(&top, b"ftyp").map(|b| d[b.hdr_start..b.end].to_vec());
    let moov = find_child(&top, b"moov").ok_or_else(unsupported)?;
    let moov_children = parse_boxes_full(d, moov.body_start, moov.end)?;

    let mvhd = find_child(&moov_children, b"mvhd")
        .ok_or_else(|| corrupt("missing_required_box", "mvhd box not found"))?;
    let (mvhd_timescale, mvhd_duration) = read_time_fields(d, mvhd.body_start)?;

    let mut templates = Vec::new();
    let mut track_metas = Vec::new();

    for trak in moov_children.iter().filter(|b| &b.typ == b"trak") {
        let trak_children = parse_boxes_full(d, trak.body_start, trak.end)?;
        let mdia = find_child(&trak_children, b"mdia")
            .ok_or_else(|| corrupt("missing_required_box", "mdia box not found"))?;
        let mdia_children = parse_boxes_full(d, mdia.body_start, mdia.end)?;
        let hdlr = find_child(&mdia_children, b"hdlr")
            .ok_or_else(|| corrupt("missing_required_box", "hdlr box not found"))?;
        let handler = parse_hdlr(d, hdlr.body_start, hdlr.end)?;
        let track_index = track_metas.len();
        let codec_type = if &handler == b"vide" {
            "video"
        } else if &handler == b"soun" {
            "audio"
        } else {
            return Err(unsupported_track_error(d, track_index, &handler));
        };

        let mdhd = find_child(&mdia_children, b"mdhd")
            .ok_or_else(|| corrupt("missing_required_box", "mdhd box not found"))?;
        let (mdhd_timescale, mdhd_duration) = read_time_fields(d, mdhd.body_start)?;

        let minf = find_child(&mdia_children, b"minf")
            .ok_or_else(|| corrupt("missing_required_box", "minf box not found"))?;
        let minf_children = parse_boxes_full(d, minf.body_start, minf.end)?;
        let stbl = find_child(&minf_children, b"stbl")
            .ok_or_else(|| corrupt("missing_required_box", "stbl box not found"))?;
        let stbl_children = parse_boxes_full(d, stbl.body_start, stbl.end)?;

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
        let chunks = build_chunks(&sizes, &stsc_entries, &offsets, d.len() as u64)?;

        let mut codec_name = "unknown".to_string();
        let mut channels: Option<u32> = None;
        let mut sample_rate: Option<u32> = None;
        if let Some(stsd) = find_child(&stbl_children, b"stsd") {
            if let Ok((es, ee, fourcc)) = parse_stsd_first_entry(d, stsd.body_start, stsd.end) {
                let f = fourcc_to_string(&fourcc);
                codec_name = if codec_type == "video" {
                    map_video_codec(&f)
                } else {
                    map_audio_codec(&f)
                };
                if codec_type == "audio" && f == "mp4a" {
                    if let Some(ot) = find_esds_object_type(&d[es..ee]) {
                        codec_name = match ot {
                            0x40 => "aac".to_string(),
                            0x6B | 0x69 => "mp3".to_string(),
                            _ => codec_name,
                        };
                    }
                }
                if codec_type == "audio" {
                    if let Some((ch, sr)) = parse_audio_entry(d, es, ee) {
                        channels = Some(ch);
                        sample_rate = Some(sr);
                    }
                }
            }
        }

        templates.push(TrakTemplate {
            trak_children,
            mdia_children,
            minf_children,
            stbl_children,
        });
        track_metas.push(TrackMeta {
            codec_type: codec_type.to_string(),
            codec_name,
            chunks,
            mdhd_timescale,
            mdhd_duration,
            channels,
            sample_rate,
        });
    }

    Ok(InputParsed {
        ftyp_raw,
        moov_children,
        templates,
        track_metas,
        mvhd_timescale,
        mvhd_duration,
    })
}

// ===================== stbl table readers =====================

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

fn build_chunks(
    sizes: &[u32],
    stsc_entries: &[(u32, u32, u32)],
    chunk_offsets: &[u64],
    total_len: u64,
) -> R<Vec<Vec<(u64, u32)>>> {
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
    let mut chunks = Vec::with_capacity(num_chunks as usize);
    let mut sample_idx = 0usize;
    for c in 0..num_chunks as usize {
        let cnt = per_chunk_counts[c] as usize;
        let mut chunk_samples = Vec::with_capacity(cnt);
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
            chunk_samples.push((offset, sz));
            offset = end;
            sample_idx += 1;
        }
        chunks.push(chunk_samples);
    }
    if sample_idx != sizes.len() {
        return Err(corrupt(
            "invalid_header",
            "sample count mismatch between stsz and stsc",
        ));
    }
    Ok(chunks)
}

// ===================== Box builders =====================

fn wrap_box(typ: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 16);
    let total = payload.len() as u64 + 8;
    if total <= u32::MAX as u64 {
        out.extend_from_slice(&(total as u32).to_be_bytes());
        out.extend_from_slice(typ);
    } else {
        out.extend_from_slice(&1u32.to_be_bytes());
        out.extend_from_slice(typ);
        out.extend_from_slice(&(payload.len() as u64 + 16).to_be_bytes());
    }
    out.extend_from_slice(payload);
    out
}

fn build_mdat(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 16);
    out.extend_from_slice(&1u32.to_be_bytes());
    out.extend_from_slice(b"mdat");
    out.extend_from_slice(&(payload.len() as u64 + 16).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

fn synth_ftyp_m4a() -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(b"M4A ");
    payload.extend_from_slice(&512u32.to_be_bytes());
    payload.extend_from_slice(b"M4A ");
    payload.extend_from_slice(b"isom");
    payload.extend_from_slice(b"iso2");
    wrap_box(b"ftyp", &payload)
}

fn patch_mvhd_duration(mvhd_box: &[u8], new_duration: u64) -> Vec<u8> {
    let mut out = mvhd_box.to_vec();
    if out.len() < 4 {
        return out;
    }
    let size32 = u32::from_be_bytes([out[0], out[1], out[2], out[3]]);
    let body_offset: usize = if size32 == 1 { 16 } else { 8 };
    if body_offset >= out.len() {
        return out;
    }
    let version = out[body_offset];
    if version == 1 {
        let off = body_offset + 24;
        if off + 8 <= out.len() {
            out[off..off + 8].copy_from_slice(&new_duration.to_be_bytes());
        }
    } else {
        let off = body_offset + 16;
        if off + 4 <= out.len() {
            let v = new_duration.min(u32::MAX as u64) as u32;
            out[off..off + 4].copy_from_slice(&v.to_be_bytes());
        }
    }
    out
}

fn build_stsc(chunks: &[usize]) -> Vec<u8> {
    let mut entries: Vec<(u32, u32)> = Vec::new();
    for (i, &cnt) in chunks.iter().enumerate() {
        let chunk_no = (i + 1) as u32;
        let cnt32 = cnt as u32;
        if let Some(last) = entries.last() {
            if last.1 == cnt32 {
                continue;
            }
        }
        entries.push((chunk_no, cnt32));
    }
    let mut payload = Vec::new();
    payload.extend_from_slice(&0u32.to_be_bytes());
    payload.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for (fc, spc) in &entries {
        payload.extend_from_slice(&fc.to_be_bytes());
        payload.extend_from_slice(&spc.to_be_bytes());
        payload.extend_from_slice(&1u32.to_be_bytes());
    }
    wrap_box(b"stsc", &payload)
}

fn build_stco(offsets: &[u64]) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(&0u32.to_be_bytes());
    payload.extend_from_slice(&(offsets.len() as u32).to_be_bytes());
    for &o in offsets {
        payload.extend_from_slice(&(o as u32).to_be_bytes());
    }
    wrap_box(b"stco", &payload)
}

fn build_co64(offsets: &[u64]) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(&0u32.to_be_bytes());
    payload.extend_from_slice(&(offsets.len() as u32).to_be_bytes());
    for &o in offsets {
        payload.extend_from_slice(&o.to_be_bytes());
    }
    wrap_box(b"co64", &payload)
}

fn rebuild_stbl(d: &[u8], children: &[BoxFull], stsc_bytes: &[u8], stco_bytes: &[u8]) -> Vec<u8> {
    let mut payload = Vec::new();
    let mut inserted = false;
    for c in children {
        if &c.typ == b"stco" || &c.typ == b"co64" || &c.typ == b"stsc" {
            if !inserted {
                payload.extend_from_slice(stsc_bytes);
                payload.extend_from_slice(stco_bytes);
                inserted = true;
            }
        } else {
            payload.extend_from_slice(&d[c.hdr_start..c.end]);
        }
    }
    if !inserted {
        payload.extend_from_slice(stsc_bytes);
        payload.extend_from_slice(stco_bytes);
    }
    wrap_box(b"stbl", &payload)
}

fn rebuild_minf(d: &[u8], children: &[BoxFull], stbl_bytes: &[u8]) -> Vec<u8> {
    let mut payload = Vec::new();
    for c in children {
        if &c.typ == b"stbl" {
            payload.extend_from_slice(stbl_bytes);
        } else {
            payload.extend_from_slice(&d[c.hdr_start..c.end]);
        }
    }
    wrap_box(b"minf", &payload)
}

fn rebuild_mdia(d: &[u8], children: &[BoxFull], minf_bytes: &[u8]) -> Vec<u8> {
    let mut payload = Vec::new();
    for c in children {
        if &c.typ == b"minf" {
            payload.extend_from_slice(minf_bytes);
        } else {
            payload.extend_from_slice(&d[c.hdr_start..c.end]);
        }
    }
    wrap_box(b"mdia", &payload)
}

fn rebuild_trak(d: &[u8], children: &[BoxFull], mdia_bytes: &[u8]) -> Vec<u8> {
    let mut payload = Vec::new();
    for c in children {
        if &c.typ == b"mdia" {
            payload.extend_from_slice(mdia_bytes);
        } else {
            payload.extend_from_slice(&d[c.hdr_start..c.end]);
        }
    }
    wrap_box(b"trak", &payload)
}

fn build_moov_single(
    d: &[u8],
    moov_children: &[BoxFull],
    template: &TrakTemplate,
    rel_offsets: &[u64],
    sample_counts: &[usize],
    base: u64,
    use_co64: bool,
    patched_mvhd: &[u8],
    selected_trak_position: usize,
) -> Vec<u8> {
    let abs_offsets: Vec<u64> = rel_offsets.iter().map(|&r| base + r).collect();
    let stsc_bytes = build_stsc(sample_counts);
    let stco_bytes = if use_co64 {
        build_co64(&abs_offsets)
    } else {
        build_stco(&abs_offsets)
    };
    let stbl_bytes = rebuild_stbl(d, &template.stbl_children, &stsc_bytes, &stco_bytes);
    let minf_bytes = rebuild_minf(d, &template.minf_children, &stbl_bytes);
    let mdia_bytes = rebuild_mdia(d, &template.mdia_children, &minf_bytes);
    let trak_bytes = rebuild_trak(d, &template.trak_children, &mdia_bytes);

    let mut payload = Vec::new();
    let mut trak_counter = 0usize;
    for c in moov_children {
        if &c.typ == b"trak" {
            if trak_counter == selected_trak_position {
                payload.extend_from_slice(&trak_bytes);
            }
            trak_counter += 1;
        } else if &c.typ == b"mvhd" {
            payload.extend_from_slice(patched_mvhd);
        } else {
            payload.extend_from_slice(&d[c.hdr_start..c.end]);
        }
    }
    wrap_box(b"moov", &payload)
}

struct Selection {
    track_index: usize,
    audio_ordinal: usize,
    audio_count: usize,
}

fn select_track(parsed: &InputParsed, requested: Option<usize>) -> R<Selection> {
    let audio_indices: Vec<usize> = parsed
        .track_metas
        .iter()
        .enumerate()
        .filter(|(_, m)| m.codec_type == "audio")
        .map(|(i, _)| i)
        .collect();

    let audio_count = audio_indices.len();
    if audio_count == 0 {
        return Err(PErr::new(
            "unsupported_format",
            "no_audio_track",
            "no audio track found in input",
        ));
    }

    let ordinal = requested.unwrap_or(1);
    if ordinal == 0 || ordinal > audio_count {
        let mut details = String::from("{");
        details.push_str(&format!("\"requested_track\":{},", ordinal));
        details.push_str(&format!("\"audio_track_count\":{},", audio_count));
        details.push_str("\"available_tracks\":[");
        for (idx, &ti) in audio_indices.iter().enumerate() {
            if idx > 0 {
                details.push(',');
            }
            let m = &parsed.track_metas[ti];
            let channels_str = match m.channels {
                Some(c) => c.to_string(),
                None => "null".to_string(),
            };
            details.push_str(&format!(
                "{{\"track\":{},\"stream_index\":{},\"codec_name\":\"{}\",\"channels\":{}}}",
                idx + 1,
                ti,
                json_escape(&m.codec_name),
                channels_str
            ));
        }
        details.push_str("]}");

        return Err(PErr::with_details(
            "invalid_argument",
            "track_out_of_range",
            format!(
                "audio track {} requested but input has {} audio track(s)",
                ordinal, audio_count
            ),
            details,
        ));
    }

    Ok(Selection {
        track_index: audio_indices[ordinal - 1],
        audio_ordinal: ordinal,
        audio_count,
    })
}

fn digest_track_chunks(data: &[u8], chunks: &[Vec<(u64, u32)>]) -> String {
    let mut digester = SampleDigester::new();
    for chunk in chunks {
        for &(off, size) in chunk {
            let off = off as usize;
            let size = size as usize;
            digester.add_sample(&data[off..off + size]);
        }
    }
    let (hex, _samples, _bytes) = digester.finish();
    hex
}

fn build_output(
    d: &[u8],
    parsed: &InputParsed,
    sel: &Selection,
    faststart: bool,
) -> R<(Vec<u8>, String)> {
    let sel_meta = &parsed.track_metas[sel.track_index];
    let template = &parsed.templates[sel.track_index];

    let mut mdat_payload: Vec<u8> = Vec::new();
    let mut rel_offsets: Vec<u64> = Vec::new();
    let mut sample_counts: Vec<usize> = Vec::new();
    let mut digester = SampleDigester::new();

    for chunk in &sel_meta.chunks {
        let start = mdat_payload.len() as u64;
        rel_offsets.push(start);
        sample_counts.push(chunk.len());
        for &(off, size) in chunk {
            let sample = &d[off as usize..off as usize + size as usize];
            digester.add_sample(sample);
            mdat_payload.extend_from_slice(sample);
        }
    }

    let new_duration = if sel_meta.mdhd_timescale > 0 && parsed.mvhd_timescale > 0 {
        ((sel_meta.mdhd_duration as f64) * (parsed.mvhd_timescale as f64)
            / (sel_meta.mdhd_timescale as f64))
            .round() as u64
    } else {
        parsed.mvhd_duration
    };

    let mvhd = find_child(&parsed.moov_children, b"mvhd")
        .ok_or_else(|| corrupt("missing_required_box", "mvhd box not found"))?;
    let patched_mvhd = patch_mvhd_duration(&d[mvhd.hdr_start..mvhd.end], new_duration);

    let ftyp_bytes = synth_ftyp_m4a();
    let ftyp_len = ftyp_bytes.len() as u64;

    let moov_placeholder = build_moov_single(
        d, &parsed.moov_children, template, &rel_offsets, &sample_counts, 0, false,
        &patched_mvhd, sel.track_index,
    );
    let moov_len1 = moov_placeholder.len() as u64;
    let base1 = if faststart { ftyp_len + moov_len1 + 16 } else { ftyp_len + 16 };
    let max_off1 = rel_offsets.iter().map(|&r| base1 + r).max().unwrap_or(0);

    let moov_final = if max_off1 <= u32::MAX as u64 {
        build_moov_single(
            d, &parsed.moov_children, template, &rel_offsets, &sample_counts, base1,
            false, &patched_mvhd, sel.track_index,
        )
    } else {
        let moov_placeholder2 = build_moov_single(
            d, &parsed.moov_children, template, &rel_offsets, &sample_counts, 0, true,
            &patched_mvhd, sel.track_index,
        );
        let moov_len2 = moov_placeholder2.len() as u64;
        let base2 = if faststart { ftyp_len + moov_len2 + 16 } else { ftyp_len + 16 };
        build_moov_single(
            d, &parsed.moov_children, template, &rel_offsets, &sample_counts, base2,
            true, &patched_mvhd, sel.track_index,
        )
    };

    let mdat_bytes = build_mdat(&mdat_payload);

    let mut out = Vec::with_capacity(ftyp_bytes.len() + moov_final.len() + mdat_bytes.len());
    out.extend_from_slice(&ftyp_bytes);
    if faststart {
        out.extend_from_slice(&moov_final);
        out.extend_from_slice(&mdat_bytes);
    } else {
        out.extend_from_slice(&mdat_bytes);
        out.extend_from_slice(&moov_final);
    }

    let (digest_hex, _samples, _bytes) = digester.finish();

    Ok((out, digest_hex))
}

fn detect_faststart(d: &[u8]) -> R<bool> {
    let top = parse_boxes(d, 0, d.len())?;
    let moov_i = top.iter().position(|b| &b.0 == b"moov");
    let mdat_i = top.iter().position(|b| &b.0 == b"mdat");
    match (moov_i, mdat_i) {
        (Some(m), Some(x)) => Ok(m < x),
        _ => Err(corrupt(
            "missing_required_box",
            "moov or mdat missing in output",
        )),
    }
}

// ===================== Probe binary discovery =====================

fn find_probe_path() -> Option<PathBuf> {
    let exe = env::current_exe().ok()?;
    let dir = exe.parent()?;
    let name = if cfg!(windows) { "probe.exe" } else { "probe" };
    let candidate = dir.join(name);
    if candidate.exists() {
        Some(candidate)
    } else {
        None
    }
}

// ===================== Minimal JSON parser =====================

enum Json {
    Str(String),
    Num(f64),
    Bool(bool),
    Null,
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    fn get(&self, key: &str) -> Option<&Json> {
        if let Json::Obj(items) = self {
            items.iter().find(|(k, _)| k == key).map(|(_, v)| v)
        } else {
            None
        }
    }
    fn as_str(&self) -> Option<String> {
        if let Json::Str(s) = self {
            Some(s.clone())
        } else {
            None
        }
    }
    fn as_f64(&self) -> Option<f64> {
        if let Json::Num(n) = self {
            Some(*n)
        } else {
            None
        }
    }
    fn as_i64(&self) -> Option<i64> {
        if let Json::Num(n) = self {
            Some(*n as i64)
        } else {
            None
        }
    }
}

fn parse_json(s: &str) -> Option<Json> {
    let b = s.as_bytes();
    let mut pos = 0usize;
    skip_ws(b, &mut pos);
    parse_value(b, &mut pos)
}

fn skip_ws(b: &[u8], pos: &mut usize) {
    while *pos < b.len() && matches!(b[*pos], b' ' | b'\n' | b'\r' | b'\t') {
        *pos += 1;
    }
}

fn parse_value(b: &[u8], pos: &mut usize) -> Option<Json> {
    skip_ws(b, pos);
    if *pos >= b.len() {
        return None;
    }
    match b[*pos] {
        b'{' => parse_obj(b, pos),
        b'[' => parse_arr(b, pos),
        b'"' => parse_str(b, pos).map(Json::Str),
        b't' => {
            if b[*pos..].starts_with(b"true") {
                *pos += 4;
                Some(Json::Bool(true))
            } else {
                None
            }
        }
        b'f' => {
            if b[*pos..].starts_with(b"false") {
                *pos += 5;
                Some(Json::Bool(false))
            } else {
                None
            }
        }
        b'n' => {
            if b[*pos..].starts_with(b"null") {
                *pos += 4;
                Some(Json::Null)
            } else {
                None
            }
        }
        _ => parse_num(b, pos),
    }
}

fn parse_obj(b: &[u8], pos: &mut usize) -> Option<Json> {
    *pos += 1;
    let mut items = Vec::new();
    skip_ws(b, pos);
    if *pos < b.len() && b[*pos] == b'}' {
        *pos += 1;
        return Some(Json::Obj(items));
    }
    loop {
        skip_ws(b, pos);
        let key = parse_str(b, pos)?;
        skip_ws(b, pos);
        if *pos >= b.len() || b[*pos] != b':' {
            return None;
        }
        *pos += 1;
        let val = parse_value(b, pos)?;
        items.push((key, val));
        skip_ws(b, pos);
        if *pos < b.len() && b[*pos] == b',' {
            *pos += 1;
            continue;
        }
        if *pos < b.len() && b[*pos] == b'}' {
            *pos += 1;
            break;
        }
        return None;
    }
    Some(Json::Obj(items))
}

fn parse_arr(b: &[u8], pos: &mut usize) -> Option<Json> {
    *pos += 1;
    let mut items = Vec::new();
    skip_ws(b, pos);
    if *pos < b.len() && b[*pos] == b']' {
        *pos += 1;
        return Some(Json::Arr(items));
    }
    loop {
        let val = parse_value(b, pos)?;
        items.push(val);
        skip_ws(b, pos);
        if *pos < b.len() && b[*pos] == b',' {
            *pos += 1;
            continue;
        }
        if *pos < b.len() && b[*pos] == b']' {
            *pos += 1;
            break;
        }
        return None;
    }
    Some(Json::Arr(items))
}

fn parse_str(b: &[u8], pos: &mut usize) -> Option<String> {
    if *pos >= b.len() || b[*pos] != b'"' {
        return None;
    }
    *pos += 1;
    let mut s = String::new();
    while *pos < b.len() {
        let c = b[*pos];
        if c == b'"' {
            *pos += 1;
            return Some(s);
        }
        if c == b'\\' {
            *pos += 1;
            if *pos >= b.len() {
                return None;
            }
            match b[*pos] {
                b'"' => s.push('"'),
                b'\\' => s.push('\\'),
                b'/' => s.push('/'),
                b'n' => s.push('\n'),
                b't' => s.push('\t'),
                b'r' => s.push('\r'),
                b'u' => {
                    if *pos + 4 >= b.len() {
                        return None;
                    }
                    let hex = std::str::from_utf8(&b[*pos + 1..*pos + 5]).ok()?;
                    let cp = u32::from_str_radix(hex, 16).ok()?;
                    if let Some(ch) = char::from_u32(cp) {
                        s.push(ch);
                    }
                    *pos += 4;
                }
                _ => return None,
            }
            *pos += 1;
        } else {
            let len = utf8_len(c);
            if *pos + len > b.len() {
                return None;
            }
            if let Ok(st) = std::str::from_utf8(&b[*pos..*pos + len]) {
                s.push_str(st);
            }
            *pos += len;
        }
    }
    None
}

fn utf8_len(b0: u8) -> usize {
    if b0 & 0x80 == 0 {
        1
    } else if b0 & 0xE0 == 0xC0 {
        2
    } else if b0 & 0xF0 == 0xE0 {
        3
    } else if b0 & 0xF8 == 0xF0 {
        4
    } else {
        1
    }
}

fn parse_num(b: &[u8], pos: &mut usize) -> Option<Json> {
    let start = *pos;
    if *pos < b.len() && (b[*pos] == b'-' || b[*pos] == b'+') {
        *pos += 1;
    }
    while *pos < b.len() && b[*pos].is_ascii_digit() {
        *pos += 1;
    }
    if *pos < b.len() && b[*pos] == b'.' {
        *pos += 1;
        while *pos < b.len() && b[*pos].is_ascii_digit() {
            *pos += 1;
        }
    }
    if *pos < b.len() && (b[*pos] == b'e' || b[*pos] == b'E') {
        *pos += 1;
        if *pos < b.len() && (b[*pos] == b'+' || b[*pos] == b'-') {
            *pos += 1;
        }
        while *pos < b.len() && b[*pos].is_ascii_digit() {
            *pos += 1;
        }
    }
    if *pos == start {
        return None;
    }
    let s = std::str::from_utf8(&b[start..*pos]).ok()?;
    s.parse::<f64>().ok().map(Json::Num)
}

// ===================== Probe output model =====================

struct ProbeStream {
    codec_type: Option<String>,
    codec_name: Option<String>,
    width: Option<i64>,
    height: Option<i64>,
    sample_rate: Option<i64>,
    channels: Option<i64>,
    duration: Option<f64>,
}

struct ProbeFormat {
    format_name: Option<String>,
    duration: Option<f64>,
}

struct ProbeDoc {
    streams: Vec<ProbeStream>,
    format: ProbeFormat,
}

fn extract_probe_doc(json: &Json) -> ProbeDoc {
    let mut streams = Vec::new();
    if let Some(Json::Arr(arr)) = json.get("streams") {
        for item in arr {
            streams.push(ProbeStream {
                codec_type: item.get("codec_type").and_then(|v| v.as_str()),
                codec_name: item.get("codec_name").and_then(|v| v.as_str()),
                width: item.get("width").and_then(|v| v.as_i64()),
                height: item.get("height").and_then(|v| v.as_i64()),
                sample_rate: item.get("sample_rate").and_then(|v| v.as_i64()),
                channels: item.get("channels").and_then(|v| v.as_i64()),
                duration: item.get("duration").and_then(|v| v.as_f64()),
            });
        }
    }
    let format_name = json
        .get("format")
        .and_then(|f| f.get("format_name"))
        .and_then(|v| v.as_str());
    let duration = json
        .get("format")
        .and_then(|f| f.get("duration"))
        .and_then(|v| v.as_f64());
    ProbeDoc {
        streams,
        format: ProbeFormat {
            format_name,
            duration,
        },
    }
}

fn extract_error(json: &Json) -> Option<(String, String, String)> {
    let err = json.get("error")?;
    let code = err.get("code")?.as_str()?;
    let category = err.get("category")?.as_str()?;
    let message = err.get("message")?.as_str()?;
    Some((code, category, message))
}

// ===================== Checks =====================

struct CheckResult {
    name: String,
    expected: String,
    actual: String,
    ok: bool,
}

fn str_check(name: String, a: Option<String>, b: Option<String>) -> CheckResult {
    let ok = a == b;
    CheckResult {
        name,
        expected: a.unwrap_or_default(),
        actual: b.unwrap_or_default(),
        ok,
    }
}

fn int_check(name: String, a: Option<i64>, b: Option<i64>) -> CheckResult {
    let ok = a == b;
    CheckResult {
        name,
        expected: a.map(|v| v.to_string()).unwrap_or_default(),
        actual: b.map(|v| v.to_string()).unwrap_or_default(),
        ok,
    }
}

fn dur_check(name: String, a: Option<f64>, b: Option<f64>) -> CheckResult {
    let ok = match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => (x - y).abs() <= 0.05,
        _ => false,
    };
    let fmt = |v: Option<f64>| v.map(|x| format!("{:.6}", x)).unwrap_or_default();
    CheckResult {
        name,
        expected: fmt(a),
        actual: fmt(b),
        ok,
    }
}

// ===================== Probe helper =====================

fn probe_doc(path: &str) -> R<ProbeDoc> {
    let probe_path = find_probe_path();
    let mut cmd = match &probe_path {
        Some(p) => Command::new(p),
        None => Command::new("probe"),
    };
    cmd.arg("--format").arg("json").arg(path);
    let out = match cmd.output() {
        Ok(o) => o,
        Err(_) => {
            return Err(PErr::new(
                "verification_failed",
                "probe_unavailable",
                format!("failed to spawn probe binary for {}", path),
            ))
        }
    };
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        if let Some((code, category, message)) =
            parse_json(&stderr).and_then(|j| extract_error(&j))
        {
            return Err(PErr::new(
                &category,
                &code,
                format!("probe failed on {}: {}", path, message),
            ));
        }
        return Err(PErr::new(
            "verification_failed",
            "mismatch",
            format!("probe failed on {} with unparseable error output", path),
        ));
    }
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let json = parse_json(&stdout).ok_or_else(|| {
        PErr::new(
            "verification_failed",
            "mismatch",
            format!("could not parse probe json for {}", path),
        )
    })?;
    Ok(extract_probe_doc(&json))
}

// ===================== Verification =====================

fn verify(
    input_path: &str,
    temp_path: &str,
    faststart: bool,
    sel: &Selection,
    input_metas: &[TrackMeta],
    input_digest: &str,
    output_digest: &str,
) -> R<(ProbeDoc, Option<f64>, Vec<CheckResult>)> {
    let input_doc = probe_doc(input_path)?;

    let mut audio_seen = 0usize;
    let mut in_stream: Option<&ProbeStream> = None;
    for s in &input_doc.streams {
        if s.codec_type.as_deref() == Some("audio") {
            audio_seen += 1;
            if audio_seen == sel.audio_ordinal {
                in_stream = Some(s);
                break;
            }
        }
    }
    let in_stream = in_stream.ok_or_else(|| {
        PErr::new(
            "verification_failed",
            "mismatch",
            "selected audio stream not found in probe output for input",
        )
    })?;
    let in_duration = in_stream.duration;
    let in_codec_type = in_stream.codec_type.clone();
    let in_codec_name = in_stream.codec_name.clone();
    let in_sample_rate = in_stream.sample_rate;
    let in_channels = in_stream.channels;

    let light = inspect_output_light(temp_path).map_err(|e| {
        PErr::new(
            "verification_failed",
            "mismatch",
            format!("output inspection failed: {}", e.message),
        )
    })?;
    let LightOutput {
        doc: output_doc,
        tracks: light_tracks,
        faststart: actual_faststart,
        mdat_payload_bytes,
        file_size: out_size,
    } = light;

    let out0 = output_doc.streams.get(0);

    let mut checks = Vec::new();
    checks.push(int_check(
        "stream_count".to_string(),
        Some(1),
        Some(output_doc.streams.len() as i64),
    ));
    checks.push(str_check(
        "stream0.codec_type".to_string(),
        in_codec_type,
        out0.and_then(|s| s.codec_type.clone()),
    ));
    checks.push(str_check(
        "stream0.codec_name".to_string(),
        in_codec_name,
        out0.and_then(|s| s.codec_name.clone()),
    ));
    checks.push(int_check(
        "stream0.sample_rate".to_string(),
        in_sample_rate,
        out0.and_then(|s| s.sample_rate),
    ));
    checks.push(int_check(
        "stream0.channels".to_string(),
        in_channels,
        out0.and_then(|s| s.channels),
    ));
    checks.push(dur_check(
        "stream0.duration".to_string(),
        in_duration,
        out0.and_then(|s| s.duration),
    ));
    checks.push(dur_check(
        "format.duration".to_string(),
        in_duration,
        output_doc.format.duration,
    ));
    checks.push(CheckResult {
        name: "track0.payload_digest".to_string(),
        expected: input_digest.to_string(),
        actual: output_digest.to_string(),
        ok: input_digest == output_digest,
    });
    let track0_sum: u64 = light_tracks
        .get(0)
        .map(|t| t.sizes.iter().map(|&s| s as u64).sum())
        .unwrap_or(0);
    checks.push(CheckResult {
        name: "mdat_payload_size".to_string(),
        expected: track0_sum.to_string(),
        actual: mdat_payload_bytes.to_string(),
        ok: track0_sum == mdat_payload_bytes,
    });
    let expected_samples = input_metas[sel.track_index]
        .chunks
        .iter()
        .map(|c| c.len())
        .sum::<usize>() as i64;
    let actual_samples: i64 = if !light_tracks.is_empty() {
        light_tracks[0].sizes.len() as i64
    } else {
        0
    };
    checks.push(int_check(
        "track0.sample_count".to_string(),
        Some(expected_samples),
        Some(actual_samples),
    ));
    checks.push(CheckResult {
        name: "faststart".to_string(),
        expected: faststart.to_string(),
        actual: actual_faststart.to_string(),
        ok: actual_faststart == faststart,
    });
    checks.push(CheckResult {
        name: "output_size".to_string(),
        expected: "> 0".to_string(),
        actual: out_size.to_string(),
        ok: out_size > 0,
    });

    Ok((output_doc, in_duration, checks))
}

// ===================== Report model / rendering =====================

struct ReportStream {
    index: usize,
    codec_name: String,
    codec_type: String,
    samples: usize,
    duration: Option<f64>,
}

fn fmt_duration(x: f64) -> String {
    format!("{:.6}", x)
}

fn render_json_report(
    input_path: &str,
    input_format_name: Option<&str>,
    input_duration: Option<f64>,
    input_size: u64,
    input_stream_count: usize,
    output_path: &str,
    output_size: u64,
    faststart: bool,
    streams: &[ReportStream],
    verified: bool,
    checks: &[CheckResult],
    audio_count: usize,
    audio_ordinal: usize,
    track_index: usize,
    codec_name: &str,
) -> String {
    let mut out = String::new();
    out.push_str("{\n");
    out.push_str("  \"input\": {\n");
    out.push_str(&format!(
        "    \"path\": \"{}\",\n",
        json_escape(input_path)
    ));
    out.push_str(&format!(
        "    \"format_name\": \"{}\",\n",
        json_escape(input_format_name.unwrap_or(""))
    ));
    if let Some(d) = input_duration {
        out.push_str(&format!("    \"duration\": {},\n", fmt_duration(d)));
    }
    out.push_str(&format!("    \"size\": {},\n", input_size));
    out.push_str(&format!("    \"streams\": {}\n", input_stream_count));
    out.push_str("  },\n");
    out.push_str("  \"output\": {\n");
    out.push_str(&format!(
        "    \"path\": \"{}\",\n",
        json_escape(output_path)
    ));
    out.push_str(&format!("    \"size\": {},\n", output_size));
    out.push_str(&format!("    \"faststart\": {}\n", faststart));
    out.push_str("  },\n");
    out.push_str("  \"extract\": {\n");
    out.push_str(&format!("    \"audio_tracks\": {},\n", audio_count));
    out.push_str(&format!(
        "    \"selected_audio_track\": {},\n",
        audio_ordinal
    ));
    out.push_str(&format!(
        "    \"selected_stream_index\": {},\n",
        track_index
    ));
    out.push_str(&format!(
        "    \"codec_name\": \"{}\"\n",
        json_escape(codec_name)
    ));
    out.push_str("  },\n");
    out.push_str("  \"streams\": [\n");
    for (i, s) in streams.iter().enumerate() {
        out.push_str("    {\n");
        out.push_str(&format!("      \"index\": {},\n", s.index));
        out.push_str(&format!(
            "      \"codec_name\": \"{}\",\n",
            json_escape(&s.codec_name)
        ));
        out.push_str(&format!(
            "      \"codec_type\": \"{}\",\n",
            json_escape(&s.codec_type)
        ));
        if let Some(d) = s.duration {
            out.push_str(&format!("      \"samples\": {},\n", s.samples));
            out.push_str(&format!("      \"duration\": {}\n", fmt_duration(d)));
        } else {
            out.push_str(&format!("      \"samples\": {}\n", s.samples));
        }
        out.push_str("    }");
        if i + 1 < streams.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("  ],\n");
    out.push_str(&format!("  \"verified\": {},\n", verified));
    out.push_str("  \"checks\": [\n");
    for (i, c) in checks.iter().enumerate() {
        out.push_str("    {\n");
        out.push_str(&format!(
            "      \"name\": \"{}\",\n",
            json_escape(&c.name)
        ));
        out.push_str(&format!(
            "      \"expected\": \"{}\",\n",
            json_escape(&c.expected)
        ));
        out.push_str(&format!(
            "      \"actual\": \"{}\",\n",
            json_escape(&c.actual)
        ));
        out.push_str(&format!("      \"ok\": {}\n", c.ok));
        out.push_str("    }");
        if i + 1 < checks.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("  ]\n");
    out.push_str("}\n");
    out
}

fn render_xml_report(
    input_path: &str,
    input_format_name: Option<&str>,
    input_duration: Option<f64>,
    input_size: u64,
    input_stream_count: usize,
    output_path: &str,
    output_size: u64,
    faststart: bool,
    streams: &[ReportStream],
    verified: bool,
    checks: &[CheckResult],
    audio_count: usize,
    audio_ordinal: usize,
    track_index: usize,
    codec_name: &str,
) -> String {
    let mut out = String::new();
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str(&format!("<extract verified=\"{}\">\n", verified));
    out.push_str(&format!(
        "    <input path=\"{}\" format_name=\"{}\"{} size=\"{}\" streams=\"{}\"/>\n",
        xml_escape(input_path),
        xml_escape(input_format_name.unwrap_or("")),
        match input_duration {
            Some(d) => format!(" duration=\"{}\"", fmt_duration(d)),
            None => String::new(),
        },
        input_size,
        input_stream_count
    ));
    out.push_str(&format!(
        "    <output path=\"{}\" size=\"{}\" faststart=\"{}\"/>\n",
        xml_escape(output_path),
        output_size,
        faststart
    ));
    out.push_str(&format!(
        "    <selection audio_tracks=\"{}\" selected_audio_track=\"{}\" selected_stream_index=\"{}\" codec_name=\"{}\"/>\n",
        audio_count,
        audio_ordinal,
        track_index,
        xml_escape(codec_name)
    ));
    out.push_str("    <streams>\n");
    for s in streams {
        out.push_str(&format!(
            "        <stream index=\"{}\" codec_name=\"{}\" codec_type=\"{}\" samples=\"{}\"{}/>\n",
            s.index,
            xml_escape(&s.codec_name),
            xml_escape(&s.codec_type),
            s.samples,
            match s.duration {
                Some(d) => format!(" duration=\"{}\"", fmt_duration(d)),
                None => String::new(),
            }
        ));
    }
    out.push_str("    </streams>\n");
    out.push_str("    <checks>\n");
    for c in checks {
        out.push_str(&format!(
            "        <check name=\"{}\" expected=\"{}\" actual=\"{}\" ok=\"{}\"/>\n",
            xml_escape(&c.name),
            xml_escape(&c.expected),
            xml_escape(&c.actual),
            c.ok
        ));
    }
    out.push_str("    </checks>\n");
    out.push_str("</extract>\n");
    out
}

fn render_csv_report(
    input_path: &str,
    input_format_name: Option<&str>,
    input_duration: Option<f64>,
    input_size: u64,
    input_stream_count: usize,
    output_path: &str,
    output_size: u64,
    faststart: bool,
    streams: &[ReportStream],
    verified: bool,
    checks: &[CheckResult],
    audio_count: usize,
    audio_ordinal: usize,
    track_index: usize,
    codec_name: &str,
) -> String {
    let mut out = String::new();
    let dur_s = input_duration.map(fmt_duration).unwrap_or_default();
    out.push_str(&format!(
        "input,{},{},{},{},{}\n",
        csv_escape(input_path),
        csv_escape(input_format_name.unwrap_or("")),
        csv_escape(&dur_s),
        input_size,
        input_stream_count
    ));
    out.push_str(&format!(
        "output,{},{},{}\n",
        csv_escape(output_path),
        output_size,
        faststart
    ));
    out.push_str(&format!(
        "extract,{},{},{},{}\n",
        audio_count,
        audio_ordinal,
        track_index,
        csv_escape(codec_name)
    ));
    for s in streams {
        let dur_s = s.duration.map(fmt_duration).unwrap_or_default();
        out.push_str(&format!(
            "stream,{},{},{},{},{}\n",
            s.index,
            csv_escape(&s.codec_name),
            csv_escape(&s.codec_type),
            s.samples,
            csv_escape(&dur_s)
        ));
    }
    for c in checks {
        out.push_str(&format!(
            "check,{},{},{},{}\n",
            csv_escape(&c.name),
            csv_escape(&c.expected),
            csv_escape(&c.actual),
            c.ok
        ));
    }
    out.push_str(&format!("verified,{}\n", verified));
    out
}

// ===================== CLI =====================

struct Args {
    format: String,
    faststart: bool,
    overwrite: bool,
    track: Option<usize>,
    input: String,
    output: String,
}

fn parse_args(args: &[String]) -> Option<Args> {
    let mut format = "json".to_string();
    let mut faststart = true;
    let mut overwrite = false;
    let mut track: Option<usize> = None;
    let mut input: Option<String> = None;
    let mut output: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--format" {
            i += 1;
            if i >= args.len() {
                return None;
            }
            format = args[i].clone();
        } else if let Some(v) = a.strip_prefix("--format=") {
            format = v.to_string();
        } else if a == "--faststart" {
            faststart = true;
        } else if a == "--no-faststart" {
            faststart = false;
        } else if a == "--overwrite" {
            overwrite = true;
        } else if a == "--track" {
            i += 1;
            if i >= args.len() {
                return None;
            }
            match args[i].parse::<usize>() {
                Ok(v) => track = Some(v),
                Err(_) => return None,
            }
        } else if let Some(v) = a.strip_prefix("--track=") {
            match v.parse::<usize>() {
                Ok(n) => track = Some(n),
                Err(_) => return None,
            }
        } else if a == "--output" {
            i += 1;
            if i >= args.len() {
                return None;
            }
            output = Some(args[i].clone());
        } else if let Some(v) = a.strip_prefix("--output=") {
            output = Some(v.to_string());
        } else if a.starts_with('-') {
            return None;
        } else {
            if input.is_some() {
                return None;
            }
            input = Some(a.clone());
        }
        i += 1;
    }
    let input = input?;
    let output = output?;
    if format != "json" && format != "xml" && format != "csv" {
        return None;
    }
    Some(Args {
        format,
        faststart,
        overwrite,
        track,
        input,
        output,
    })
}

fn abs_path(p: &str) -> PathBuf {
    let path = Path::new(p);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        match env::current_dir() {
            Ok(cwd) => cwd.join(path),
            Err(_) => path.to_path_buf(),
        }
    }
}

fn paths_equal(a: &str, b: &str) -> bool {
    let ca = fs::canonicalize(a);
    let cb = fs::canonicalize(b);
    match (ca, cb) {
        (Ok(x), Ok(y)) => x == y,
        _ => abs_path(a) == abs_path(b),
    }
}

fn run(args: &Args) -> R<String> {
    if paths_equal(&args.input, &args.output) {
        return Err(PErr::new(
            "io_error",
            "output_is_input",
            "output path must differ from input path",
        ));
    }
    if Path::new(&args.output).exists() && !args.overwrite {
        return Err(PErr::new(
            "io_error",
            "output_exists",
            format!("output file already exists: {}", args.output),
        ));
    }
    if args.output.to_lowercase().ends_with(".wav") {
        return Err(PErr::new(
            "unsupported_format",
            "decode_required",
            "WAV output requires decoding; extract only performs stream copy to M4A",
        ));
    }

    let data = fs::read(&args.input).map_err(|e| io_err(&e, &args.input))?;
    let parsed = parse_input(&data)?;
    let sel = select_track(&parsed, args.track)?;

    let (out_bytes, out_digest) = build_output(&data, &parsed, &sel, args.faststart)?;
    let in_digest = digest_track_chunks(&data, &parsed.track_metas[sel.track_index].chunks);

    let temp_path = format!("{}.part", args.output);
    let _ = fs::remove_file(&temp_path);
    if let Err(e) = fs::write(&temp_path, &out_bytes) {
        let _ = fs::remove_file(&temp_path);
        return Err(PErr::new(
            "io_error",
            "write_failed",
            format!("failed to write temp output: {}", e),
        ));
    }

    let verify_result = verify(
        &args.input,
        &temp_path,
        args.faststart,
        &sel,
        &parsed.track_metas,
        &in_digest,
        &out_digest,
    );

    let (_output_doc, selected_duration, checks) = match verify_result {
        Ok(x) => x,
        Err(e) => {
            let _ = fs::remove_file(&temp_path);
            return Err(e);
        }
    };

    let failed: Vec<&str> = checks
        .iter()
        .filter(|c| !c.ok)
        .map(|c| c.name.as_str())
        .collect();
    if !failed.is_empty() {
        let _ = fs::remove_file(&temp_path);
        return Err(PErr::new(
            "verification_failed",
            "mismatch",
            format!("verification checks failed: {}", failed.join(", ")),
        ));
    }

    let input_doc_for_report = match probe_doc(&args.input) {
        Ok(d) => d,
        Err(e) => {
            let _ = fs::remove_file(&temp_path);
            return Err(e);
        }
    };

    if Path::new(&args.output).exists() {
        if args.overwrite {
            if let Err(e) = fs::remove_file(&args.output) {
                let _ = fs::remove_file(&temp_path);
                return Err(PErr::new(
                    "io_error",
                    "write_failed",
                    format!("failed to remove existing output: {}", e),
                ));
            }
        } else {
            let _ = fs::remove_file(&temp_path);
            return Err(PErr::new(
                "io_error",
                "output_exists",
                format!("output file already exists: {}", args.output),
            ));
        }
    }

    if let Err(e) = fs::rename(&temp_path, &args.output) {
        let _ = fs::remove_file(&temp_path);
        return Err(PErr::new(
            "io_error",
            "write_failed",
            format!("failed to rename temp output to final path: {}", e),
        ));
    }

    let output_size = fs::metadata(&args.output)
        .map(|m| m.len())
        .unwrap_or(out_bytes.len() as u64);

    let sel_meta = &parsed.track_metas[sel.track_index];
    let samples: usize = sel_meta.chunks.iter().map(|c| c.len()).sum();
    let report_streams = vec![ReportStream {
        index: 0,
        codec_name: sel_meta.codec_name.clone(),
        codec_type: sel_meta.codec_type.clone(),
        samples,
        duration: selected_duration,
    }];

    let input_size = data.len() as u64;
    let input_stream_count = input_doc_for_report.streams.len();
    let input_format_name = input_doc_for_report.format.format_name.clone();
    let input_duration = input_doc_for_report.format.duration;

    let report = match args.format.as_str() {
        "json" => render_json_report(
            &args.input,
            input_format_name.as_deref(),
            input_duration,
            input_size,
            input_stream_count,
            &args.output,
            output_size,
            args.faststart,
            &report_streams,
            true,
            &checks,
            sel.audio_count,
            sel.audio_ordinal,
            sel.track_index,
            &sel_meta.codec_name,
        ),
        "xml" => render_xml_report(
            &args.input,
            input_format_name.as_deref(),
            input_duration,
            input_size,
            input_stream_count,
            &args.output,
            output_size,
            args.faststart,
            &report_streams,
            true,
            &checks,
            sel.audio_count,
            sel.audio_ordinal,
            sel.track_index,
            &sel_meta.codec_name,
        ),
        "csv" => render_csv_report(
            &args.input,
            input_format_name.as_deref(),
            input_duration,
            input_size,
            input_stream_count,
            &args.output,
            output_size,
            args.faststart,
            &report_streams,
            true,
            &checks,
            sel.audio_count,
            sel.audio_ordinal,
            sel.track_index,
            &sel_meta.codec_name,
        ),
        _ => unreachable!(),
    };

    Ok(report)
}

fn main() {
    let code = real_main();
    let _ = std::io::Write::flush(&mut std::io::stdout());
    std::process::exit(code);
}

fn real_main() -> i32 {
    let mut rec = usage::Usage::start(
        "extract",
        &[
            "--format",
            "--faststart",
            "--no-faststart",
            "--output",
            "--overwrite",
            "--track",
        ],
    );

    let args_raw: Vec<String> = env::args().skip(1).collect();
    let parsed = parse_args(&args_raw);
    let args = match parsed {
        Some(a) => a,
        None => {
            eprintln!(
                "Usage: extract [--format json|xml|csv] [--faststart | --no-faststart] [--overwrite] [--track <n>] <input> --output <path>"
            );
            rec.set_end("usage", None);
            return 2;
        }
    };

    rec.set_files(&[&args.input, &args.output]);

    match run(&args) {
        Ok(s) => {
            print!("{}", s);
            0
        }
        Err(e) => {
            eprintln!("{}", err_json(&e));
            rec.set_end(&e.category, Some(&e.code));
            1
        }
    }
}
