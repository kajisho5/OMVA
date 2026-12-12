
use std::env;
use std::fs;
use omva::{csv_escape, err_json, json_escape, load_media, parse_boxes, xml_escape, BoxRec, PErr, R};

#[path = "usage.rs"]
mod usage;

// ===================== Error handling =====================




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

/// probe spec §2.4: the input must be a regular file. The file type is checked from
/// metadata taken before any read, so a FIFO/device/socket/directory is rejected
/// without reading (reading one could block forever).
fn check_regular(path: &str) -> R<fs::Metadata> {
    let meta = fs::metadata(path).map_err(|e| io_err(&e, path))?;
    if !meta.file_type().is_file() {
        return Err(PErr::new(
            "io_error",
            "io_error",
            format!("not a regular file: {}", path),
        ));
    }
    Ok(meta)
}

fn read_input(path: &str) -> R<Vec<u8>> {
    // The byte length to read is fixed from the metadata taken in `check_regular`;
    // bytes appended afterwards are not part of the input.
    use std::io::Read as _;
    let meta = check_regular(path)?;
    let len = meta.len() as usize;
    let mut buf: Vec<u8> = Vec::new();
    buf.try_reserve_exact(len).map_err(|_| {
        PErr::new(
            "io_error",
            "io_error",
            format!("failed to allocate {} bytes for {}", len, path),
        )
    })?;
    buf.resize(len, 0);
    let mut file = fs::File::open(path).map_err(|e| io_err(&e, path))?;
    file.read_exact(&mut buf).map_err(|e| io_err(&e, path))?;
    Ok(buf)
}

// ===================== Streaming MP4 detection =====================
//
// Mirrors `detect_format`'s precedence (RIFF/WAVE and "ID3" magic win over the
// mp4 box-header sniff) and `looks_like_mp4`'s algorithm exactly, but reads
// only a handful of small box headers from the file instead of loading the
// whole thing. This lets MP4 input go straight to `omva::load_media` (which
// never materializes `mdat` payload bytes) while every other format keeps
// using the full in-memory `read_input` + parser path unchanged.

fn file_looks_like_mp4(file: &mut fs::File, file_len: u64, path: &str) -> R<bool> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    const KNOWN: [&[u8; 4]; 9] = [
        b"ftyp", b"moov", b"mdat", b"free", b"skip", b"wide", b"pnot", b"uuid", b"meta",
    ];

    let mut pos: u64 = 0;
    let mut count: u32 = 0;
    while pos + 8 <= file_len && count < 8 {
        file.seek(SeekFrom::Start(pos)).map_err(|e| io_err(&e, path))?;
        let mut hdr8 = [0u8; 8];
        file.read_exact(&mut hdr8).map_err(|e| io_err(&e, path))?;
        let size32 = u32::from_be_bytes([hdr8[0], hdr8[1], hdr8[2], hdr8[3]]);
        let typ = [hdr8[4], hdr8[5], hdr8[6], hdr8[7]];

        if KNOWN.iter().any(|k| k.as_slice() == typ) {
            return Ok(true);
        }

        let (hdr, bs): (u64, u64) = if size32 == 1 {
            if pos + 16 > file_len {
                return Ok(false);
            }
            file.seek(SeekFrom::Start(pos + 8)).map_err(|e| io_err(&e, path))?;
            let mut ext = [0u8; 8];
            file.read_exact(&mut ext).map_err(|e| io_err(&e, path))?;
            (16, u64::from_be_bytes(ext))
        } else if size32 == 0 {
            break;
        } else {
            (8, size32 as u64)
        };

        if bs < hdr {
            return Ok(false);
        }
        pos += bs;
        count += 1;
    }

    Ok(false)
}

fn sniff_is_mp4(path: &str, file_len: u64) -> R<bool> {
    use std::io::Read as _;
    let mut file = fs::File::open(path).map_err(|e| io_err(&e, path))?;

    let mut head = [0u8; 12];
    let mut read_len = 0usize;
    while read_len < head.len() {
        let n = file
            .read(&mut head[read_len..])
            .map_err(|e| io_err(&e, path))?;
        if n == 0 {
            break;
        }
        read_len += n;
    }

    if read_len >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WAVE" {
        return Ok(false);
    }
    if read_len >= 3 && &head[0..3] == b"ID3" {
        return Ok(false);
    }

    file_looks_like_mp4(&mut file, file_len, path)
}

// ===================== Data model =====================

#[derive(Default, Clone)]
struct Stream {
    index: usize,
    codec_name: String,
    codec_type: String,
    width: Option<u32>,
    height: Option<u32>,
    avg_frame_rate: Option<f64>,
    sample_rate: Option<u32>,
    channels: Option<u32>,
    bit_rate: Option<i64>,
    duration: Option<f64>,
}

struct FormatInfo {
    format_name: String,
    duration: Option<f64>,
    size: u64,
    bit_rate: Option<i64>,
}

enum FieldVal {
    Str(String),
    Int(i64),
    Num(String),
}

fn fieldval_plain(v: &FieldVal) -> String {
    match v {
        FieldVal::Str(s) => s.clone(),
        FieldVal::Int(i) => i.to_string(),
        FieldVal::Num(s) => s.clone(),
    }
}

fn fieldval_json(v: &FieldVal) -> String {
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

fn stream_fields(s: &Stream) -> Vec<(&'static str, Option<FieldVal>)> {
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

fn format_fields(f: &FormatInfo) -> Vec<(&'static str, Option<FieldVal>)> {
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

fn render_all(format: &str, streams: &[Stream], fi: &FormatInfo) -> String {
    match format {
        "json" => render_json(streams, fi),
        "xml" => render_xml(streams, fi),
        "csv" => render_csv(streams, fi),
        _ => unreachable!(),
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

// ===================== MP4 / MOV =====================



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

fn parse_mp4(d: &[u8], file_len: u64) -> R<(Vec<Stream>, FormatInfo)> {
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

    let size = file_len;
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

fn parse_mp3(d: &[u8]) -> R<(Vec<Stream>, FormatInfo)> {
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

fn parse_wav(d: &[u8]) -> R<(Vec<Stream>, FormatInfo)> {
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

fn detect_format(data: &[u8]) -> Option<&'static str> {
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

fn parse_args(args: &[String]) -> Option<(String, String)> {
    let mut format = "json".to_string();
    let mut file: Option<String> = None;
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
        } else if a.starts_with('-') {
            return None;
        } else {
            if file.is_some() {
                return None;
            }
            file = Some(a.clone());
        }
        i += 1;
    }
    let file = file?;
    if format != "json" && format != "xml" && format != "csv" {
        return None;
    }
    Some((format, file))
}

fn process(path: &str, format: &str) -> R<String> {
    // probe spec §2.4: metadata-only regular-file check up front, matching
    // `read_input`'s error shape exactly, before any streaming or reading.
    let meta = check_regular(path)?;
    let file_len = meta.len();

    // MP4 input streams through `load_media` (never materializes mdat
    // payload bytes). Everything else falls back to the full in-memory
    // read + existing parsers, unchanged.
    if sniff_is_mp4(path, file_len)? {
        let media = load_media(path)?;
        let (streams, fi) = parse_mp4(&media.data, media.file_len)?;
        return Ok(render_all(format, &streams, &fi));
    }

    let data = read_input(path)?;
    let kind = detect_format(&data).ok_or_else(unsupported)?;
    let (streams, fi) = match kind {
        "mp4" => parse_mp4(&data, data.len() as u64)?,
        "mp3" => parse_mp3(&data)?,
        "wav" => parse_wav(&data)?,
        _ => return Err(unsupported()),
    };
    Ok(render_all(format, &streams, &fi))
}

fn main() {
    let code = real_main();
    let _ = std::io::Write::flush(&mut std::io::stdout());
    std::process::exit(code);
}

fn real_main() -> i32 {
    let mut rec = usage::Usage::start("probe", &["--format"]);

    let args: Vec<String> = env::args().skip(1).collect();
    let parsed = parse_args(&args);
    let (format, file) = match parsed {
        Some(x) => x,
        None => {
            eprintln!("Usage: probe [--format json|xml|csv] <file>");
            rec.set_end("usage", None);
            return 2;
        }
    };

    rec.set_files(&[&file]);

    match process(&file, &format) {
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
