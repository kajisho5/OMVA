#![allow(dead_code)]

use std::env;
use std::path::PathBuf;
use std::process::Command;
use omva::measure::wav;
use omva::presentation::{keep, length, read_edit_list, read_sample_delta, Timing};
use omva::{csv_escape, json_escape, parse_boxes_full, xml_escape, BoxFull, BoxRec, PErr, R};

#[path = "usage.rs"]
mod usage;

#[path = "mp3_tables.rs"]
mod mp3_tables;

#[path = "mp3.rs"]
mod mp3;

// ===================== Error handling =====================




pub fn corrupt(code: &str, msg: &str) -> PErr {
    PErr::new("corrupt_file", code, msg)
}

pub fn unsupported(code: &str, msg: &str) -> PErr {
    PErr::new("unsupported_format", code, msg)
}

pub fn io_err(code: &str, msg: &str) -> PErr {
    PErr::new("io_error", code, msg)
}


// ===================== Escaping =====================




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

/// Samples per channel of one AAC-LC access unit (frameLengthFlag = 0).
pub const FRAME_LENGTH: usize = 1024;

pub struct AudioTrackData {
    pub track_index: usize,
    pub audio_ordinal: usize,
    pub codec_name: String,
    pub object_type_indication: Option<u8>,
    pub mp4a_channels: u32,
    pub mp4a_sample_rate: u32,
    pub asc: Vec<u8>,
    pub timing: Timing,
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
    let (movie_timescale, _mvhd_duration) = read_time_fields(d, mvhd.body_start)?;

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

        let mut edits = Vec::new();
        if let Some(edts) = find_child(&trak_children, b"edts") {
            if let Ok(edts_children) = parse_boxes_full(d, edts.body_start, edts.end) {
                if let Some(elst) = find_child(&edts_children, b"elst") {
                    edits = read_edit_list(d, elst.body_start, elst.end)?;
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

        let last_delta = find_child(&stbl_children, b"stts").and_then(|stts| {
            read_sample_delta(d, stts.body_start, stts.end, samples.len().checked_sub(1)?)
        });

        let audio_ordinal = audio_tracks.len() + 1;
        audio_tracks.push(AudioTrackData {
            track_index,
            audio_ordinal,
            codec_name,
            object_type_indication,
            mp4a_channels,
            mp4a_sample_rate,
            asc,
            timing: Timing {
                movie_timescale,
                media_timescale: mdhd_timescale,
                last_delta,
                edits,
            },
            samples,
        });
    }

    Ok(DecodeInput {
        audio_tracks,
        total_streams,
    })
}

// ===================== Probe machinery =====================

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
    let probe_path = match probe_path {
        Some(p) => p,
        None => {
            return Err(PErr::new(
                "verification_failed",
                "probe_unavailable",
                "no probe binary was found next to the executable; refusing to search PATH",
            ));
        }
    };
    let mut cmd = Command::new(&probe_path);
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

/// Joint stereo of a channel pair with a common window (ISO/IEC 14496-3
/// §4.6.8 and §4.6.13): M/S, intensity and noise that both channels share.
/// `ms_mask_present` is 0, 1 (`ms_used` was transmitted) or 2 (all bands).
pub fn apply_ms_intensity(
    left: &mut IcsData,
    right: &mut IcsData,
    ms_mask_present: u8,
    ms_used: &[Vec<bool>],
) {
    let info = &left.info;
    let is_short = info.window_sequence == 2;

    let mut win_base = 0usize;
    for (g, &glen) in info.group_lengths.iter().enumerate() {
        for sfb in 0..info.max_sfb.min(info.swb_offsets.len().saturating_sub(1)) {
            let codebook = |ics: &IcsData| ics.sect_cb.get(g).and_then(|row| row.get(sfb)).copied().unwrap_or(0);
            let factor = |ics: &IcsData| ics.sf.get(g).and_then(|row| row.get(sfb)).copied().unwrap_or(0);
            let (l_cb, r_cb) = (codebook(left), codebook(right));
            let used = ms_mask_present == 1 && ms_used.get(g).and_then(|row| row.get(sfb)).copied().unwrap_or(false);
            let flagged = used || ms_mask_present == 2;

            // The right channel as a multiple of the left one, or M/S.
            let gain = match (l_cb, r_cb) {
                // Intensity. The mask turns the sign around only if it was
                // transmitted band by band.
                (_, 14 | 15) => {
                    let gain = 0.5f32.powf(0.25 * factor(right) as f32);
                    Some(if (r_cb == 14) != used { -gain } else { gain })
                }
                // Noise in both channels: flagged bands share the random
                // values, each channel keeps its energy.
                (13, 13) if flagged => Some(2f32.powf(0.25 * (factor(right) - factor(left)) as f32)),
                // A codebook of 0 stands for a spectrum of zeros, which takes
                // part in M/S like any other: mid alone is the same signal in
                // both channels.
                (0..=11, 0..=11) if flagged => None,
                _ => continue,
            };

            let band = info.swb_offsets[sfb] as usize..info.swb_offsets[sfb + 1] as usize;
            for w in win_base..win_base + glen {
                let base = if is_short { w * 128 } else { 0 };
                for i in band.clone().map(|k| base + k).take_while(|&i| i < 1024) {
                    let l = left.spec[i];
                    if let Some(gain) = gain {
                        right.spec[i] = l * gain;
                    } else {
                        let r = right.spec[i];
                        left.spec[i] = l + r;
                        right.spec[i] = l - r;
                    }
                }
            }
        }
        win_base += glen;
    }
}

/// Intensity codebooks stand for the right channel of a pair with a common
/// window. In any other channel they have no meaning.
fn refuse_intensity(ics: &IcsData) -> R<()> {
    if ics.sect_cb.iter().flatten().any(|cb| matches!(cb, 14 | 15)) {
        return Err(corrupt("invalid_bitstream", "intensity codebook outside the right channel of a pair with a common window"));
    }
    Ok(())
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
    pub pcm: Vec<Vec<f32>>, pub frames_decoded: usize, pub priming_skipped: usize,
    pub trailing_skipped: usize }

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
                    refuse_intensity(&ics)?;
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
                        if ms_mask == 3 {
                            return Err(corrupt("invalid_bitstream", "reserved value of ms_mask_present"));
                        }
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
                        refuse_intensity(&ics0)?;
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
                        refuse_intensity(&ics0)?;
                        refuse_intensity(&ics1)?;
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

    let decoded = frames_decoded * FRAME_LENGTH;
    let parts = track.timing.presented(frames_decoded, FRAME_LENGTH, cfg.sample_rate)?;
    for ch in outputs.iter_mut() {
        keep(ch, &parts);
    }

    Ok(DecodedTrack {
        sample_rate: cfg.sample_rate,
        channels: cfg.channels,
        pcm: outputs,
        frames_decoded,
        priming_skipped: parts[0].start,
        trailing_skipped: decoded - parts[parts.len() - 1].end,
    })
}
// ---------- PART 6: WAV writing, verification, reports, CLI, run(), main() ----------

fn build_wav(decoded: &DecodedTrack) -> Vec<u8> {
    let channels = decoded.channels.max(1) as u32;
    let sample_rate = decoded.sample_rate;
    let frame_count = decoded.pcm.get(0).map(|c| c.len()).unwrap_or(0);
    let byte_rate = sample_rate * channels * 2;
    let block_align = (channels * 2) as u16;
    let data_len: u32 = (frame_count as u64 * channels as u64 * 2).min(u32::MAX as u64) as u32;

    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    let riff_size: u32 = 36u32.wrapping_add(data_len);
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&(channels as u16).to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());

    for i in 0..frame_count {
        for ch in 0..decoded.channels {
            let x = decoded.pcm.get(ch).and_then(|c| c.get(i)).copied().unwrap_or(0.0);
            let clamped = if x > 1.0 { 1.0 } else if x < -1.0 { -1.0 } else { x };
            let scaled = (clamped * 32767.0).round();
            let s = scaled as i16;
            out.extend_from_slice(&s.to_le_bytes());
        }
    }
    out
}

// ---------- Report model ----------

struct DecodeReportStream {
    index: usize,
    codec_name: String,
    codec_type: String,
    samples: usize,
    duration: Option<f64>,
}

fn fmt_duration(x: f64) -> String {
    format!("{:.6}", x)
}

struct InputFacts {
    path: String,
    format_name: String,
    duration: Option<f64>,
    size: u64,
    streams: usize,
}

struct OutputFacts {
    path: String,
    size: u64,
}

struct DecodeFacts {
    audio_tracks: usize,
    selected_audio_track: usize,
    selected_stream_index: usize,
    codec_name: String,
    profile: String,
    frames: usize,
    samples_per_channel: usize,
    priming_samples: usize,
    trailing_samples: usize,
    sample_rate: u32,
    channels: usize,
    peak_abs: f64,
    rms: f64,
}

fn render_json_report(
    input: &InputFacts,
    output: &OutputFacts,
    decode: &DecodeFacts,
    streams: &[DecodeReportStream],
    verified: bool,
    checks: &[CheckResult],
) -> String {
    let mut s = String::new();
    s.push_str("{\n");
    s.push_str("  \"input\": {\n");
    s.push_str(&format!("    \"path\": \"{}\",\n", json_escape(&input.path)));
    s.push_str(&format!("    \"format_name\": \"{}\",\n", json_escape(&input.format_name)));
    if let Some(d) = input.duration {
        s.push_str(&format!("    \"duration\": {},\n", fmt_duration(d)));
    }
    s.push_str(&format!("    \"size\": {},\n", input.size));
    s.push_str(&format!("    \"streams\": {}\n", input.streams));
    s.push_str("  },\n");

    s.push_str("  \"output\": {\n");
    s.push_str(&format!("    \"path\": \"{}\",\n", json_escape(&output.path)));
    s.push_str(&format!("    \"size\": {}\n", output.size));
    s.push_str("  },\n");

    s.push_str("  \"decode\": {\n");
    s.push_str(&format!("    \"audio_tracks\": {},\n", decode.audio_tracks));
    s.push_str(&format!("    \"selected_audio_track\": {},\n", decode.selected_audio_track));
    s.push_str(&format!("    \"selected_stream_index\": {},\n", decode.selected_stream_index));
    s.push_str(&format!("    \"codec_name\": \"{}\",\n", json_escape(&decode.codec_name)));
    s.push_str(&format!("    \"profile\": \"{}\",\n", json_escape(&decode.profile)));
    s.push_str(&format!("    \"frames\": {},\n", decode.frames));
    s.push_str(&format!("    \"samples_per_channel\": {},\n", decode.samples_per_channel));
    s.push_str(&format!("    \"priming_samples\": {},\n", decode.priming_samples));
    s.push_str(&format!("    \"trailing_samples\": {},\n", decode.trailing_samples));
    s.push_str(&format!("    \"sample_rate\": {},\n", decode.sample_rate));
    s.push_str(&format!("    \"channels\": {},\n", decode.channels));
    s.push_str(&format!("    \"peak_abs\": {},\n", format!("{:.6}", decode.peak_abs)));
    s.push_str(&format!("    \"rms\": {}\n", format!("{:.6}", decode.rms)));
    s.push_str("  },\n");

    s.push_str("  \"streams\": [\n");
    for (i, st) in streams.iter().enumerate() {
        s.push_str("    {\n");
        s.push_str(&format!("      \"index\": {},\n", st.index));
        s.push_str(&format!("      \"codec_name\": \"{}\",\n", json_escape(&st.codec_name)));
        s.push_str(&format!("      \"codec_type\": \"{}\",\n", json_escape(&st.codec_type)));
        if let Some(d) = st.duration {
            s.push_str(&format!("      \"samples\": {},\n", st.samples));
            s.push_str(&format!("      \"duration\": {}\n", fmt_duration(d)));
        } else {
            s.push_str(&format!("      \"samples\": {}\n", st.samples));
        }
        if i + 1 < streams.len() {
            s.push_str("    },\n");
        } else {
            s.push_str("    }\n");
        }
    }
    s.push_str("  ],\n");

    s.push_str(&format!("  \"verified\": {},\n", verified));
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
    s.push_str("}\n");
    s
}

fn render_xml_report(
    input: &InputFacts,
    output: &OutputFacts,
    decode: &DecodeFacts,
    streams: &[DecodeReportStream],
    verified: bool,
    checks: &[CheckResult],
) -> String {
    let mut s = String::new();
    s.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    s.push_str(&format!("<decode verified=\"{}\">\n", verified));

    s.push_str("  <input");
    s.push_str(&format!(" path=\"{}\"", xml_escape(&input.path)));
    s.push_str(&format!(" format_name=\"{}\"", xml_escape(&input.format_name)));
    if let Some(d) = input.duration {
        s.push_str(&format!(" duration=\"{}\"", fmt_duration(d)));
    }
    s.push_str(&format!(" size=\"{}\"", input.size));
    s.push_str(&format!(" streams=\"{}\"", input.streams));
    s.push_str(" />\n");

    s.push_str("  <output");
    s.push_str(&format!(" path=\"{}\"", xml_escape(&output.path)));
    s.push_str(&format!(" size=\"{}\"", output.size));
    s.push_str(" />\n");

    s.push_str("  <selection");
    s.push_str(&format!(" audio_tracks=\"{}\"", decode.audio_tracks));
    s.push_str(&format!(" selected_audio_track=\"{}\"", decode.selected_audio_track));
    s.push_str(&format!(" selected_stream_index=\"{}\"", decode.selected_stream_index));
    s.push_str(&format!(" codec_name=\"{}\"", xml_escape(&decode.codec_name)));
    s.push_str(&format!(" profile=\"{}\"", xml_escape(&decode.profile)));
    s.push_str(&format!(" frames=\"{}\"", decode.frames));
    s.push_str(&format!(" samples_per_channel=\"{}\"", decode.samples_per_channel));
    s.push_str(&format!(" priming_samples=\"{}\"", decode.priming_samples));
    s.push_str(&format!(" trailing_samples=\"{}\"", decode.trailing_samples));
    s.push_str(&format!(" sample_rate=\"{}\"", decode.sample_rate));
    s.push_str(&format!(" channels=\"{}\"", decode.channels));
    s.push_str(&format!(" peak_abs=\"{:.6}\"", decode.peak_abs));
    s.push_str(&format!(" rms=\"{:.6}\"", decode.rms));
    s.push_str(" />\n");

    s.push_str("  <streams>\n");
    for st in streams {
        s.push_str("    <stream");
        s.push_str(&format!(" index=\"{}\"", st.index));
        s.push_str(&format!(" codec_name=\"{}\"", xml_escape(&st.codec_name)));
        s.push_str(&format!(" codec_type=\"{}\"", xml_escape(&st.codec_type)));
        s.push_str(&format!(" samples=\"{}\"", st.samples));
        if let Some(d) = st.duration {
            s.push_str(&format!(" duration=\"{}\"", fmt_duration(d)));
        }
        s.push_str(" />\n");
    }
    s.push_str("  </streams>\n");

    s.push_str("  <checks>\n");
    for c in checks {
        s.push_str("    <check");
        s.push_str(&format!(" name=\"{}\"", xml_escape(&c.name)));
        s.push_str(&format!(" expected=\"{}\"", xml_escape(&c.expected)));
        s.push_str(&format!(" actual=\"{}\"", xml_escape(&c.actual)));
        s.push_str(&format!(" ok=\"{}\"", c.ok));
        s.push_str(" />\n");
    }
    s.push_str("  </checks>\n");

    s.push_str("</decode>\n");
    s
}

fn render_csv_report(
    input: &InputFacts,
    output: &OutputFacts,
    decode: &DecodeFacts,
    streams: &[DecodeReportStream],
    verified: bool,
    checks: &[CheckResult],
) -> String {
    let mut s = String::new();
    s.push_str(&format!(
        "input,{},{},{},{},{}\n",
        csv_escape(&input.path),
        csv_escape(&input.format_name),
        input.duration.map(fmt_duration).unwrap_or_default(),
        input.size,
        input.streams
    ));
    s.push_str(&format!("output,{},{}\n", csv_escape(&output.path), output.size));
    s.push_str(&format!(
        "decode,{},{},{},{},{},{},{},{},{},{},{},{:.6},{:.6}\n",
        decode.audio_tracks,
        decode.selected_audio_track,
        decode.selected_stream_index,
        csv_escape(&decode.codec_name),
        csv_escape(&decode.profile),
        decode.frames,
        decode.samples_per_channel,
        decode.priming_samples,
        decode.trailing_samples,
        decode.sample_rate,
        decode.channels,
        decode.peak_abs,
        decode.rms
    ));
    for st in streams {
        s.push_str(&format!(
            "stream,{},{},{},{},{}\n",
            st.index,
            csv_escape(&st.codec_name),
            csv_escape(&st.codec_type),
            st.samples,
            st.duration.map(fmt_duration).unwrap_or_default()
        ));
    }
    for c in checks {
        s.push_str(&format!(
            "check,{},{},{},{}\n",
            csv_escape(&c.name),
            csv_escape(&c.expected),
            csv_escape(&c.actual),
            c.ok
        ));
    }
    s.push_str(&format!("verified,{}\n", verified));
    s
}

// ---------- Verification ----------

/// Counts the samples of the written WAV that do not correspond to the PCM
/// they were written from (docs/audio-decode-spec.md §8.2). A PCM value that
/// is missing or not a finite number corresponds to nothing.
fn mismatched_samples(file: &[u8], decoded: &DecodedTrack) -> R<u64> {
    let frames = decoded.pcm.iter().map(|c| c.len()).max().unwrap_or(0);
    wav::mismatched_samples(file, "decode", frames, decoded.channels, |frame, channel| {
        match decoded.pcm.get(channel).and_then(|c| c.get(frame)) {
            Some(x) if x.is_finite() => x.clamp(-1.0, 1.0) as f64 * 32767.0,
            _ => f64::NAN,
        }
    })
}

/// The last exit check of both decoders: reads the temporary file back and
/// looks at every sample in it.
fn samples_check(temp_path: &str, decoded: &DecodedTrack) -> R<CheckResult> {
    let file = std::fs::read(temp_path).map_err(|e| {
        PErr::new(
            "verification_failed",
            "probe_unavailable",
            format!("failed to read the temp output back: {}", e),
        )
    })?;
    let count = mismatched_samples(&file, decoded);
    Ok(CheckResult {
        name: "mismatched_samples".to_string(),
        expected: "0".to_string(),
        ok: matches!(count, Ok(0)),
        actual: match count {
            Ok(n) => n.to_string(),
            Err(e) => e.message,
        },
    })
}

fn verify(
    input_path: &str,
    temp_path: &str,
    sel: &AudioTrackData,
    decoded: &DecodedTrack,
    in_doc: &ProbeDoc,
) -> R<Vec<CheckResult>> {
    let out_doc = probe_doc(temp_path)?;

    let mut audio_seen = 0usize;
    let mut in_stream_opt: Option<&crate::ProbeStream> = None;
    for st in in_doc.streams.iter() {
        if st.codec_type.as_deref() == Some("audio") {
            audio_seen += 1;
            if audio_seen == sel.audio_ordinal {
                in_stream_opt = Some(st);
                break;
            }
        }
    }
    let in_stream = match in_stream_opt {
        Some(s) => s,
        None => {
            return Err(PErr {
                code: "selected_audio_stream_missing".to_string(),
                category: "verification_failed".to_string(),
                message: format!(
                    "could not locate selected audio stream (ordinal {}) in input probe for {}",
                    sel.audio_ordinal, input_path
                ),
                details: None,
            });
        }
    };

    let out_stream0 = out_doc.streams.get(0);
    let mut checks = Vec::new();
    checks.push(int_check("stream_count".to_string(), Some(1), Some(out_doc.streams.len() as i64)));
    checks.push(str_check("stream0.codec_type".to_string(), Some("audio".to_string()),
        out_stream0.and_then(|s| s.codec_type.clone())));
    checks.push(int_check("stream0.sample_rate".to_string(),
        in_stream.sample_rate,
        out_stream0.and_then(|s| s.sample_rate)));
    checks.push(int_check("stream0.channels".to_string(),
        in_stream.channels,
        out_stream0.and_then(|s| s.channels)));
    checks.push(dur_check("stream0.duration".to_string(),
        in_stream.duration,
        out_stream0.and_then(|s| s.duration)));
    checks.push(dur_check("format.duration".to_string(),
        in_stream.duration,
        out_doc.format.duration));
    checks.push(int_check("frames_decoded".to_string(),
        Some(sel.samples.len() as i64), Some(decoded.frames_decoded as i64)));
    let parts = sel.timing.presented(sel.samples.len(), FRAME_LENGTH, decoded.sample_rate)?;
    let expected_pcm = length(&parts) as i64;
    let actual_pcm = decoded.pcm.get(0).map(|c| c.len()).unwrap_or(0) as i64;
    checks.push(int_check("pcm_samples".to_string(), Some(expected_pcm), Some(actual_pcm)));

    let out_size = std::fs::metadata(temp_path).map(|m| m.len()).unwrap_or(0);
    checks.push(CheckResult {
        name: "output_size".to_string(),
        expected: "> 0".to_string(),
        actual: out_size.to_string(),
        ok: out_size > 0,
    });

    checks.push(samples_check(temp_path, decoded)?);

    Ok(checks)
}

// ---------- CLI ----------

struct Args {
    format: String,
    overwrite: bool,
    track: Option<usize>,
    input: String,
    output: String,
}

fn parse_args(args: &[String]) -> Option<Args> {
    let mut format = "json".to_string();
    let mut overwrite = false;
    let mut track: Option<usize> = None;
    let mut input: Option<String> = None;
    let mut output: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--overwrite" {
            overwrite = true;
            i += 1;
        } else if a == "--format" {
            i += 1;
            if i >= args.len() {
                return None;
            }
            let v = &args[i];
            if v == "json" || v == "xml" || v == "csv" {
                format = v.clone();
            } else {
                return None;
            }
            i += 1;
        } else if let Some(v) = a.strip_prefix("--format=") {
            if v == "json" || v == "xml" || v == "csv" {
                format = v.to_string();
            } else {
                return None;
            }
            i += 1;
        } else if a == "--track" {
            i += 1;
            if i >= args.len() {
                return None;
            }
            let n: usize = args[i].parse().ok()?;
            track = Some(n);
            i += 1;
        } else if let Some(v) = a.strip_prefix("--track=") {
            let n: usize = v.parse().ok()?;
            track = Some(n);
            i += 1;
        } else if a == "--output" {
            i += 1;
            if i >= args.len() {
                return None;
            }
            output = Some(args[i].clone());
            i += 1;
        } else if let Some(v) = a.strip_prefix("--output=") {
            output = Some(v.to_string());
            i += 1;
        } else if a.starts_with("--") {
            return None;
        } else {
            if input.is_some() {
                return None;
            }
            input = Some(a.clone());
            i += 1;
        }
    }

    let input = input?;
    let output = output?;

    Some(Args {
        format,
        overwrite,
        track,
        input,
        output,
    })
}

fn abs_path(p: &str) -> String {
    let path = std::path::Path::new(p);
    if path.is_absolute() {
        path.to_string_lossy().to_string()
    } else {
        match std::env::current_dir() {
            Ok(cwd) => cwd.join(path).to_string_lossy().to_string(),
            Err(_) => p.to_string(),
        }
    }
}

fn paths_equal(a: &str, b: &str) -> bool {
    abs_path(a) == abs_path(b)
}

// ---------- run() ----------

fn run(args: &Args) -> R<String> {
    if paths_equal(&args.input, &args.output) {
        return Err(io_err("output_is_input", "output path must differ from input path"));
    }

    if std::path::Path::new(&args.output).exists() && !args.overwrite {
        return Err(io_err(
            "output_exists",
            "output file already exists; use --overwrite to replace it",
        ));
    }

    if !args.output.to_lowercase().ends_with(".wav") {
        return Err(unsupported(
            "unsupported_output",
            "decode writes WAV; the output path must end in .wav",
        ));
    }

    let data = std::fs::read(&args.input).map_err(|e| {
        io_err("read_failed", &format!("failed to read input {}: {}", args.input, e))
    })?;

    if mp3::looks_like_mp3(&data) {
        return run_mp3(args, &data);
    }

    let parsed = parse_input(&data)?;

    if parsed.audio_tracks.is_empty() {
        return Err(unsupported("no_audio_track", "input contains no audio track"));
    }

    let ordinal = args.track.unwrap_or(1);
    if ordinal == 0 || ordinal > parsed.audio_tracks.len() {
        return Err(PErr {
            code: "track_out_of_range".to_string(),
            category: "invalid_argument".to_string(),
            message: format!(
                "track {} out of range (1..={})",
                ordinal,
                parsed.audio_tracks.len()
            ),
            details: None,
        });
    }

    let sel = &parsed.audio_tracks[ordinal - 1];

    if sel.codec_name != "aac" {
        return Err(unsupported(
            "unsupported_codec",
            &format!("unsupported codec '{}'; only aac is supported", sel.codec_name),
        ));
    }
    if let Some(v) = sel.object_type_indication {
        if v != 0x40 {
            return Err(unsupported(
                "unsupported_codec",
                &format!("unsupported object_type_indication 0x{:02x}; only AAC (0x40) is supported", v),
            ));
        }
    }

    let decoded = decode_aac(sel)?;

    let temp_path = format!("{}.part", args.output);
    let _ = std::fs::remove_file(&temp_path);

    if let Err(e) = std::fs::write(&temp_path, build_wav(&decoded)) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(io_err("write_failed", &format!("failed to write temp output: {}", e)));
    }

    let in_doc = match probe_doc(&args.input) {
        Ok(d) => d,
        Err(e) => {
            let _ = std::fs::remove_file(&temp_path);
            return Err(e);
        }
    };

    let checks = match verify(&args.input, &temp_path, sel, &decoded, &in_doc) {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_file(&temp_path);
            return Err(e);
        }
    };

    let failed: Vec<&str> = checks
        .iter()
        .filter(|c| !c.ok)
        .map(|c| c.name.as_str())
        .collect();
    if !failed.is_empty() {
        let _ = std::fs::remove_file(&temp_path);
        return Err(PErr {
            code: "mismatch".to_string(),
            category: "verification_failed".to_string(),
            message: format!("verification failed for checks: {}", failed.join(", ")),
            details: None,
        });
    }

    if std::path::Path::new(&args.output).exists() {
        if let Err(e) = std::fs::remove_file(&args.output) {
            let _ = std::fs::remove_file(&temp_path);
            return Err(io_err(
                "write_failed",
                &format!("failed to remove existing output: {}", e),
            ));
        }
    }

    if let Err(e) = std::fs::rename(&temp_path, &args.output) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(io_err(
            "write_failed",
            &format!("failed to move temp output into place: {}", e),
        ));
    }

    let input_size = data.len() as u64;
    let input_streams = in_doc.streams.len();
    let format_name = in_doc.format.format_name.clone().unwrap_or_default();
    let format_duration = in_doc.format.duration;

    let output_size = std::fs::metadata(&args.output).map(|m| m.len()).unwrap_or(0);

    let samples_per_channel = decoded.pcm.get(0).map(|c| c.len()).unwrap_or(0);
    let duration = if decoded.sample_rate > 0 {
        samples_per_channel as f64 / decoded.sample_rate as f64
    } else {
        0.0
    };

    let mut sum_sq: f64 = 0.0;
    let mut count: u64 = 0;
    let mut peak: f64 = 0.0;
    for ch in decoded.pcm.iter() {
        for &x in ch.iter() {
            let xv = x as f64;
            let ax = xv.abs();
            if ax > peak {
                peak = ax;
            }
            sum_sq += xv * xv;
            count += 1;
        }
    }
    let rms = if count > 0 { (sum_sq / count as f64).sqrt() } else { 0.0 };

    let input_facts = InputFacts {
        path: args.input.clone(),
        format_name,
        duration: format_duration,
        size: input_size,
        streams: input_streams,
    };
    let output_facts = OutputFacts {
        path: args.output.clone(),
        size: output_size,
    };
    let decode_facts = DecodeFacts {
        audio_tracks: parsed.audio_tracks.len(),
        selected_audio_track: ordinal,
        selected_stream_index: sel.track_index,
        codec_name: sel.codec_name.clone(),
        profile: "LC".to_string(),
        frames: decoded.frames_decoded,
        samples_per_channel,
        priming_samples: decoded.priming_skipped,
        trailing_samples: decoded.trailing_skipped,
        sample_rate: decoded.sample_rate,
        channels: decoded.channels,
        peak_abs: peak,
        rms,
    };

    let streams = vec![DecodeReportStream {
        index: 0,
        codec_name: "pcm_s16le".to_string(),
        codec_type: "audio".to_string(),
        samples: samples_per_channel,
        duration: Some(duration),
    }];

    let verified = true;

    let report = match args.format.as_str() {
        "xml" => render_xml_report(&input_facts, &output_facts, &decode_facts, &streams, verified, &checks),
        "csv" => render_csv_report(&input_facts, &output_facts, &decode_facts, &streams, verified, &checks),
        _ => render_json_report(&input_facts, &output_facts, &decode_facts, &streams, verified, &checks),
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
        "decode",
        &["--format", "--output", "--overwrite", "--track"],
    );

    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(&raw_args) {
        Some(a) => a,
        None => {
            eprintln!(
                "Usage: decode [--format json|xml|csv] [--overwrite] [--track <n>] <input> --output <path>"
            );
            rec.set_end("usage", None);
            return 2;
        }
    };

    rec.set_files(&[&args.input, &args.output]);

    match run(&args) {
        Ok(report) => {
            println!("{}", report);
            0
        }
        Err(e) => {
            let msg = format!(
                "{{\"error\": {{\"code\": \"{}\", \"category\": \"{}\", \"message\": \"{}\"}}}}",
                json_escape(&e.code),
                json_escape(&e.category),
                json_escape(&e.message)
            );
            eprintln!("{}", msg);
            rec.set_end(&e.category, Some(&e.code));
            1
        }
    }
}

// ===================== MP3 decode path =====================

fn verify_mp3(
    input_path: &str,
    temp_path: &str,
    info: &mp3::Mp3Info,
    decoded: &DecodedTrack,
    in_doc: &ProbeDoc,
) -> R<Vec<CheckResult>> {
    let _ = input_path;
    let out_doc = probe_doc(temp_path)?;

    let in_stream = in_doc
        .streams
        .iter()
        .find(|s| s.codec_type.as_deref() == Some("audio"))
        .ok_or_else(|| {
            PErr::new(
                "verification_failed",
                "selected_audio_stream_missing",
                "input has no audio stream to verify against".to_string(),
            )
        })?;

    let mut checks: Vec<CheckResult> = Vec::new();

    checks.push(CheckResult {
        name: "stream_count".to_string(),
        expected: "1".to_string(),
        actual: out_doc.streams.len().to_string(),
        ok: out_doc.streams.len() == 1,
    });

    let out_stream0 = out_doc.streams.get(0);

    checks.push(CheckResult {
        name: "stream0_codec_type".to_string(),
        expected: "audio".to_string(),
        actual: out_stream0
            .and_then(|s| s.codec_type.clone())
            .unwrap_or_default(),
        ok: out_stream0.map(|s| s.codec_type.as_deref() == Some("audio")).unwrap_or(false),
    });

    checks.push(int_check(
        "stream0.sample_rate".to_string(),
        in_stream.sample_rate,
        out_stream0.and_then(|s| s.sample_rate),
    ));

    checks.push(int_check(
        "stream0.channels".to_string(),
        in_stream.channels,
        out_stream0.and_then(|s| s.channels),
    ));

    checks.push(dur_check(
        "stream0.duration".to_string(),
        in_stream.duration,
        out_stream0.and_then(|s| s.duration),
    ));

    checks.push(dur_check(
        "format.duration".to_string(),
        in_stream.duration,
        out_doc.format.duration,
    ));

    checks.push(int_check(
        "frames_decoded".to_string(),
        Some(info.frames as i64),
        Some(decoded.frames_decoded as i64),
    ));

    let pcm_len = decoded.pcm.get(0).map(|c| c.len()).unwrap_or(0);
    checks.push(int_check(
        "pcm_samples".to_string(),
        Some(info.total_samples as i64),
        Some(pcm_len as i64),
    ));

    let out_meta = std::fs::metadata(temp_path).ok();
    let out_size = out_meta.map(|m| m.len()).unwrap_or(0);
    checks.push(CheckResult {
        name: "output_size".to_string(),
        expected: "> 0".to_string(),
        actual: out_size.to_string(),
        ok: out_size > 0,
    });

    checks.push(samples_check(temp_path, decoded)?);

    Ok(checks)
}

fn run_mp3(args: &Args, data: &[u8]) -> R<String> {
    let ordinal = args.track.unwrap_or(1);
    if ordinal != 1 {
        return Err(PErr::new(
            "invalid_argument",
            "track_out_of_range",
            format!("track {} out of range (1..=1)", ordinal),
        ));
    }

    let (decoded, info) = mp3::decode_mp3(data)?;

    let temp_path = format!("{}.part", args.output);
    if std::path::Path::new(&temp_path).exists() {
        let _ = std::fs::remove_file(&temp_path);
    }

    if let Err(e) = std::fs::write(&temp_path, build_wav(&decoded)) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(io_err(
            "write_failed",
            &format!("failed to write temp output: {}", e),
        ));
    }

    let in_doc = match probe_doc(&args.input) {
        Ok(d) => d,
        Err(e) => {
            let _ = std::fs::remove_file(&temp_path);
            return Err(e);
        }
    };

    let checks = match verify_mp3(&args.input, &temp_path, &info, &decoded, &in_doc) {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_file(&temp_path);
            return Err(e);
        }
    };

    let failed: Vec<&CheckResult> = checks.iter().filter(|c| !c.ok).collect();
    if !failed.is_empty() {
        let names: Vec<String> = failed.iter().map(|c| c.name.clone()).collect();
        let _ = std::fs::remove_file(&temp_path);
        return Err(PErr::new(
            "verification_failed",
            "mismatch",
            format!("verification failed for checks: {}", names.join(", ")),
        ));
    }

    if std::path::Path::new(&args.output).exists() {
        if let Err(e) = std::fs::remove_file(&args.output) {
            let _ = std::fs::remove_file(&temp_path);
            return Err(io_err(
                "write_failed",
                &format!("failed to remove existing output: {}", e),
            ));
        }
    }
    if let Err(e) = std::fs::rename(&temp_path, &args.output) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(io_err(
            "write_failed",
            &format!("failed to move temp output into place: {}", e),
        ));
    }

    let samples_per_channel = decoded.pcm.get(0).map(|c| c.len()).unwrap_or(0);

    let mut peak_abs: f64 = 0.0;
    let mut sum_sq: f64 = 0.0;
    let mut total_count: u64 = 0;
    for ch in decoded.pcm.iter() {
        for &s in ch.iter() {
            let a = s.abs() as f64;
            if a > peak_abs {
                peak_abs = a;
            }
            sum_sq += (s as f64) * (s as f64);
            total_count += 1;
        }
    }
    let rms = if total_count > 0 {
        (sum_sq / total_count as f64).sqrt()
    } else {
        0.0
    };

    let out_meta = std::fs::metadata(&args.output).ok();
    let out_size = out_meta.map(|m| m.len()).unwrap_or(0);

    let input_facts = InputFacts {
        path: args.input.clone(),
        format_name: in_doc.format.format_name.clone().unwrap_or_default(),
        duration: in_doc.format.duration,
        size: data.len() as u64,
        streams: in_doc.streams.len(),
    };

    let output_facts = OutputFacts {
        path: args.output.clone(),
        size: out_size,
    };

    let duration = if decoded.sample_rate > 0 {
        Some(samples_per_channel as f64 / decoded.sample_rate as f64)
    } else {
        None
    };

    let decode_facts = DecodeFacts {
        audio_tracks: 1,
        selected_audio_track: 1,
        selected_stream_index: 0,
        codec_name: "mp3".to_string(),
        profile: info.profile.clone(),
        frames: decoded.frames_decoded,
        samples_per_channel,
        priming_samples: decoded.priming_skipped,
        trailing_samples: decoded.trailing_skipped,
        sample_rate: decoded.sample_rate,
        channels: decoded.channels,
        peak_abs,
        rms,
    };

    let streams = vec![DecodeReportStream {
        index: 0,
        codec_name: "pcm_s16le".to_string(),
        codec_type: "audio".to_string(),
        samples: samples_per_channel,
        duration,
    }];

    let verified = true;

    let report = match args.format.as_str() {
        "xml" => render_xml_report(&input_facts, &output_facts, &decode_facts, &streams, verified, &checks),
        "csv" => render_csv_report(&input_facts, &output_facts, &decode_facts, &streams, verified, &checks),
        _ => render_json_report(&input_facts, &output_facts, &decode_facts, &streams, verified, &checks),
    };

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two channels of pseudo-random values, some of them beyond full scale.
    fn decoded() -> DecodedTrack {
        let mut seed = 0x2545_f491u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed as f32 / u32::MAX as f32) * 2.4 - 1.2
        };
        let pcm = (0..2).map(|_| (0..5000).map(|_| next()).collect()).collect();
        DecodedTrack { sample_rate: 44100, channels: 2, pcm, frames_decoded: 5, priming_skipped: 0, trailing_skipped: 0 }
    }

    /// Samples of the two channels at which the written integers differ.
    fn samples_that_differ(a: &[u8], b: &[u8]) -> u64 {
        a[44..].chunks(2).zip(b[44..].chunks(2)).filter(|(x, y)| x != y).count() as u64
    }

    #[test]
    fn what_the_writer_writes_corresponds_to_the_pcm() {
        let mut d = decoded();
        // The ends of the range, zeros, and values halfway between two integers.
        let edges = [1.0, -1.0, 1.5, -7.0, 0.0, -0.0, 0.5 / 32767.0, -2.5 / 32767.0];
        d.pcm[0][..edges.len()].copy_from_slice(&edges);
        assert_eq!(mismatched_samples(&build_wav(&d), &d).unwrap(), 0);
        let mono = DecodedTrack { channels: 1, pcm: vec![d.pcm[0].clone()], ..d };
        assert_eq!(mismatched_samples(&build_wav(&mono), &mono).unwrap(), 0);
        let empty = DecodedTrack { pcm: vec![vec![], vec![]], channels: 2, ..mono };
        assert_eq!(mismatched_samples(&build_wav(&empty), &empty).unwrap(), 0);
    }

    #[test]
    fn defects_planted_in_the_written_file_are_counted() {
        let d = decoded();
        let good = build_wav(&d);

        let swapped = DecodedTrack { pcm: vec![d.pcm[1].clone(), d.pcm[0].clone()], ..decoded() };
        let file = build_wav(&swapped);
        assert_eq!(mismatched_samples(&file, &d).unwrap(), samples_that_differ(&file, &good));
        assert!(samples_that_differ(&file, &good) > 9000);

        let mut late = good.clone();
        late.copy_within(44..good.len() - 4, 48);
        assert_eq!(mismatched_samples(&late, &d).unwrap(), samples_that_differ(&late, &good));

        let mut one = good.clone();
        one[44 + 2 * 1234] ^= 1;
        assert_eq!(mismatched_samples(&one, &d).unwrap(), 1);

        let mut short = decoded();
        short.pcm.iter_mut().for_each(|c| c.truncate(4999));
        assert_eq!(mismatched_samples(&build_wav(&short), &d).unwrap(), 2);
        assert_eq!(mismatched_samples(&good, &short).unwrap(), 2);

        // 32768 instead of 32767 moves a sample by up to one step. About half
        // of those below full scale end on another integer.
        let mut louder = decoded();
        louder.pcm.iter_mut().flatten().for_each(|x| *x = x.clamp(-1.0, 1.0) * (32768.0 / 32767.0));
        assert!(mismatched_samples(&build_wav(&louder), &d).unwrap() > 3500);
    }

    #[test]
    fn pcm_that_is_not_finite_or_missing_is_counted() {
        let mut d = decoded();
        d.pcm[0][100] = f32::NAN;
        d.pcm[1][100] = f32::INFINITY;
        d.pcm[1][101] = f32::NEG_INFINITY;
        assert_eq!(mismatched_samples(&build_wav(&d), &d).unwrap(), 3);

        let mut uneven = decoded();
        uneven.pcm[1].truncate(4990);
        assert_eq!(mismatched_samples(&build_wav(&uneven), &uneven).unwrap(), 10);
    }

    #[test]
    fn a_file_that_cannot_be_read_fails_the_check() {
        let d = decoded();
        let path = env::temp_dir().join(format!("omva-decode-test-{}.wav", std::process::id()));
        let path = path.to_str().unwrap();

        std::fs::write(path, build_wav(&d)).unwrap();
        let check = samples_check(path, &d).unwrap();
        assert_eq!((check.name.as_str(), check.actual.as_str(), check.ok), ("mismatched_samples", "0", true));

        std::fs::write(path, &build_wav(&d)[..1000]).unwrap();
        assert!(!samples_check(path, &d).unwrap().ok);

        std::fs::remove_file(path).unwrap();
        let e = samples_check(path, &d).err().unwrap();
        assert_eq!((e.category.as_str(), e.code.as_str()), ("verification_failed", "probe_unavailable"));
    }

    fn mp4_box(kind: &[u8; 4], body: &[&[u8]]) -> Vec<u8> {
        let len = 8 + body.iter().map(|b| b.len()).sum::<usize>();
        let mut out = (len as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        body.iter().for_each(|b| out.extend_from_slice(b));
        out
    }

    fn be(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_be_bytes()).collect()
    }

    /// An MP4 file with one AAC-LC track of 45 silent frames, 44.1 kHz mono.
    /// `last` is the `stts` delta of the last frame, `elst` the edit list.
    fn mp4(movie_timescale: u32, last: u32, elst: &[(u32, i32, u32)]) -> Vec<u8> {
        const FRAMES: u32 = 45;
        // One channel element without any spectral data, then the end element.
        let silence = [0u8, 0, 0, 7].repeat(FRAMES as usize);
        let ftyp = mp4_box(b"ftyp", &[b"isom", &be(&[0])]);
        let data_at = ftyp.len() as u32 + 8;

        let esds = [
            0, 0, 0, 0, 3, 22, 0, 1, 0, 4, 17, 0x40, 0x15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 5, 2, 0x12, 0x08,
        ];
        let mp4a = mp4_box(b"mp4a", &[
            &be(&[0, 1, 0, 0]),
            &[0, 1, 0, 16, 0, 0, 0, 0],
            &be(&[44100 << 16]),
            &mp4_box(b"esds", &[&esds]),
        ]);
        let stbl = mp4_box(b"stbl", &[
            &mp4_box(b"stsd", &[&be(&[0, 1]), &mp4a]),
            &mp4_box(b"stts", &[&be(&[0, 2, FRAMES - 1, 1024, 1, last])]),
            &mp4_box(b"stsc", &[&be(&[0, 1, 1, FRAMES, 1])]),
            &mp4_box(b"stsz", &[&be(&[0, 4, FRAMES])]),
            &mp4_box(b"stco", &[&be(&[0, 1, data_at])]),
        ]);
        let mdia = mp4_box(b"mdia", &[
            &mp4_box(b"mdhd", &[&be(&[0, 0, 0, 44100, 44 * 1024 + last, 0])]),
            &mp4_box(b"hdlr", &[&be(&[0, 0]), b"soun", &be(&[0, 0, 0])]),
            &mp4_box(b"minf", &[&stbl]),
        ]);
        let entries: Vec<u8> = elst.iter().flat_map(|e| be(&[e.0, e.1 as u32, e.2])).collect();
        let edts = mp4_box(b"edts", &[&mp4_box(b"elst", &[&be(&[0, elst.len() as u32]), &entries])]);
        let moov = mp4_box(b"moov", &[
            &mp4_box(b"mvhd", &[&be(&[0, 0, 0, movie_timescale, 0])]),
            &mp4_box(b"trak", &[&edts, &mdia]),
        ]);
        [ftyp, mp4_box(b"mdat", &[&silence]), moov].concat()
    }

    /// Decode the only track of the file and return its length in samples.
    fn decoded_length(file: &[u8]) -> usize {
        let input = parse_input(file).unwrap();
        decode_aac(&input.audio_tracks[0]).unwrap().pcm[0].len()
    }

    #[test]
    fn the_output_ends_where_the_file_ends_the_audio() {
        const RATE: u32 = 0x1_0000;
        // One second as ffmpeg 9.1 writes it, and as ffmpeg 6.1.1 does.
        assert_eq!(decoded_length(&mp4(44100, 1024, &[(44100, 1024, RATE)])), 44100);
        assert_eq!(decoded_length(&mp4(1000, 68, &[(1000, 1024, RATE)])), 44100);
        // No entry in the edit list: only the last frame is shorter.
        assert_eq!(decoded_length(&mp4(1000, 68, &[])), 44 * 1024 + 68);
        // Two parts of the media, the later one first.
        assert_eq!(decoded_length(&mp4(44100, 1024, &[(5000, 30000, RATE), (10000, 5000, RATE)])), 15000);
    }

    /// A channel with the given codebook, scale factor and value of all
    /// coefficients per window group and band. Bands are four coefficients
    /// wide. More than one group makes a channel of eight short windows.
    fn channel(lengths: &[usize], bands: &[&[(u8, i32, f32)]]) -> IcsData {
        let short = lengths.len() > 1;
        let max_sfb = bands[0].len();
        let mut spec = [0f32; 1024];
        let mut window = 0;
        for (row, &len) in bands.iter().zip(lengths) {
            for w in window..window + len {
                for (i, band) in row.iter().enumerate() {
                    spec[w * 128 + i * 4..][..4].fill(band.2);
                }
            }
            window += len;
        }
        IcsData {
            info: IcsInfo {
                window_sequence: if short { 2 } else { 0 },
                window_shape: 0,
                max_sfb,
                num_windows: window,
                group_lengths: lengths.to_vec(),
                swb_offsets: (0..=max_sfb as u16).map(|i| i * 4).collect(),
            },
            global_gain: 100,
            sect_cb: bands.iter().map(|row| row.iter().map(|b| b.0).collect()).collect(),
            sf: bands.iter().map(|row| row.iter().map(|b| b.1).collect()).collect(),
            spec,
            tns: TnsData { present: false, coef_res_bits: 3, filters: Vec::new() },
        }
    }

    /// The values of the bands in the long window after joint stereo.
    fn joint(left: &[(u8, i32, f32)], right: &[(u8, i32, f32)], mask: u8, used: &[bool]) -> Vec<(f32, f32)> {
        let (mut l, mut r) = (channel(&[1], &[left]), channel(&[1], &[right]));
        apply_ms_intensity(&mut l, &mut r, mask, &[used.to_vec()]);
        let bands = left.len();
        assert!(l.spec[bands * 4..].iter().chain(&r.spec[bands * 4..]).all(|&x| x == 0.0));
        (0..bands)
            .map(|b| {
                let (l, r) = (&l.spec[b * 4..b * 4 + 4], &r.spec[b * 4..b * 4 + 4]);
                assert!(l.iter().all(|x| x == &l[0]) && r.iter().all(|x| x == &r[0]));
                (l[0], r[0])
            })
            .collect()
    }

    #[test]
    fn a_band_without_side_or_mid_is_still_ms_coded() {
        // Mid alone, side alone, both, and mid in a band that is not flagged.
        let mid = [(5, 100, 0.25), (0, 0, 0.0), (11, 100, 0.25), (5, 100, 0.25)];
        let side = [(0, 0, 0.0), (5, 100, 0.25), (1, 100, 0.5), (0, 0, 0.0)];
        let both = [(0.25, 0.25), (0.25, -0.25), (0.75, -0.25)];
        let used = [true, true, true, false];
        assert_eq!(joint(&mid, &side, 1, &used), [&both[..], &[(0.25, 0.0)]].concat());
        assert_eq!(joint(&mid, &side, 2, &[false; 4]), [&both[..], &[(0.25, 0.25)]].concat());
        assert_eq!(joint(&mid, &side, 0, &[false; 4])[0], (0.25, 0.0));
    }

    #[test]
    fn intensity_is_a_multiple_of_the_left_channel() {
        // Four steps of the intensity position halve the right channel.
        let left = [(5, 100, 0.5), (5, 100, 0.5), (13, 40, 0.5), (0, 0, 0.0)];
        let right = [(15, 4, 0.0), (14, -4, 0.0), (15, 0, 0.0), (14, 0, 0.0)];
        let plain = [(0.5, 0.25), (0.5, -1.0), (0.5, 0.5), (0.0, 0.0)];
        assert_eq!(joint(&left, &right, 0, &[false; 4]), plain);
        assert_eq!(joint(&left, &right, 1, &[false; 4]), plain);
        // Only a mask that was transmitted band by band turns the sign around.
        assert_eq!(joint(&left, &right, 2, &[false; 4]), plain);
        assert_eq!(joint(&left, &right, 1, &[true; 4]), plain.map(|(l, r)| (l, -r)));
    }

    #[test]
    fn flagged_noise_is_the_same_in_both_channels() {
        // Noise in both channels, in the left one only, in the right one only.
        let left = [(13, 40, 0.5), (13, 40, 0.5), (5, 100, 0.5)];
        let right = [(13, 44, 0.125), (5, 100, 0.125), (13, 44, 0.125)];
        let own = [(0.5, 0.125); 3];
        assert_eq!(joint(&left, &right, 0, &[false; 3]), own);
        assert_eq!(joint(&left, &right, 1, &[false; 3]), own);
        // The energy of the right channel stays: four steps double the amplitude.
        assert_eq!(joint(&left, &right, 1, &[true; 3]), [(0.5, 1.0), own[1], own[2]]);
        assert_eq!(joint(&left, &right, 2, &[false; 3]), [(0.5, 1.0), own[1], own[2]]);
    }

    #[test]
    fn joint_stereo_follows_the_window_groups() {
        let lengths = [3, 5];
        let mut l = channel(&lengths, &[&[(5, 100, 0.25), (5, 100, 0.25)], &[(5, 100, 0.5), (5, 100, 0.5)]]);
        let mut r = channel(&lengths, &[&[(0, 0, 0.0), (15, 4, 0.0)], &[(5, 100, 0.125), (14, 0, 0.0)]]);
        apply_ms_intensity(&mut l, &mut r, 1, &[vec![true, false], vec![false, false]]);
        for w in 0..8 {
            let at = |ics: &IcsData, i: usize| ics.spec[w * 128 + i];
            let expected = if w < 3 { [(0.25, 0.25), (0.25, 0.125)] } else { [(0.5, 0.125), (0.5, -0.5)] };
            assert_eq!([(at(&l, 0), at(&r, 0)), (at(&l, 7), at(&r, 7))], expected, "window {w}");
            assert_eq!((at(&l, 8), at(&r, 8)), (0.0, 0.0), "window {w}");
        }
    }

    /// Decode one access unit, given as (value, number of bits), as a mono or
    /// stereo track, and return the code of the error.
    fn error_of(channels: usize, unit: &[(u32, u32)]) -> String {
        let bits: Vec<u8> = unit.iter().flat_map(|&(v, n)| (0..n).rev().map(move |i| (v >> i & 1) as u8)).collect();
        let file = mp4(44100, 1024, &[]);
        let mut track = parse_input(&file).unwrap().audio_tracks.remove(0);
        track.samples = vec![bits.chunks(8).map(|b| b.iter().enumerate().fold(0, |x, (i, b)| x | b << (7 - i))).collect()];
        // AAC-LC, 44.1 kHz, the number of channels.
        track.asc = vec![0x12, (channels as u8) << 3];
        decode_aac(&track).err().map(|e| e.code).unwrap_or_default()
    }

    #[test]
    fn misplaced_intensity_and_the_reserved_mask_are_errors() {
        // A long window with one band in one section of the given codebook,
        // the first Huffman code (delta 0) as its scale factor or intensity
        // position, and no pulse, TNS or gain control data.
        let info = [(0, 1), (0, 2), (0, 1), (1, 6), (0, 1)];
        let bands = |cb| [(cb, 4), (1, 5), (0, 1), (0, 3)];
        let end = [(7, 3), (0, 8)];
        let mono = |cb| [&[(0, 3), (0, 4), (100, 8)][..], &info, &bands(cb), &end].concat();
        assert_eq!(error_of(1, &mono(15)), "invalid_bitstream");
        assert_eq!(error_of(1, &mono(14)), "invalid_bitstream");

        let pair = |mask, left, right| {
            let head = [(1, 3), (0, 4), (1, 1)];
            [&head[..], &info, &[(mask, 2)], &[(100, 8)], &bands(left), &[(100, 8)], &bands(right), &end].concat()
        };
        assert_eq!(error_of(2, &pair(0, 14, 15)), "invalid_bitstream");
        assert_eq!(error_of(2, &pair(3, 15, 15)), "invalid_bitstream");
        // In the right channel of a pair with a common window it is allowed.
        // A codebook of 0 has no scale factor: its section ends two bits later.
        let silence = [(100, 8), (0, 4), (1, 5), (0, 3)];
        let good = [&[(1, 3), (0, 4), (1, 1)][..], &info, &[(0, 2)], &silence, &[(100, 8)], &bands(15), &end].concat();
        assert_eq!(error_of(2, &good), "");
    }
}
