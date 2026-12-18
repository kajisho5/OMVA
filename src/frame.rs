use std::io::{Read, Write};
use std::path::{Path, PathBuf};

#[path = "usage.rs"] mod usage;
#[path = "h264.rs"] mod h264;

pub struct PErr { pub code: String, pub category: String, pub message: String }
pub type R<T> = Result<T, PErr>;

pub fn corrupt(code: &str, msg: &str) -> PErr {
    PErr { code: code.to_string(), category: "corrupt_file".to_string(), message: msg.to_string() }
}
pub fn unsupported(code: &str, msg: &str) -> PErr {
    PErr { code: code.to_string(), category: "unsupported_format".to_string(), message: msg.to_string() }
}
pub fn io_err(code: &str, msg: &str) -> PErr {
    PErr { code: code.to_string(), category: "io_error".to_string(), message: msg.to_string() }
}
pub fn invalid_arg(code: &str, msg: &str) -> PErr {
    PErr { code: code.to_string(), category: "invalid_argument".to_string(), message: msg.to_string() }
}
pub fn verify_failed(code: &str, msg: &str) -> PErr {
    PErr { code: code.to_string(), category: "verification_failed".to_string(), message: msg.to_string() }
}

fn json_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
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
    if s.contains(',') || s.contains('"') || s.contains('\n') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn err_json(e: &PErr) -> String {
    format!(
        "{{\"error\":{{\"code\":\"{}\",\"category\":\"{}\",\"message\":\"{}\"}}}}",
        json_escape(&e.code), json_escape(&e.category), json_escape(&e.message)
    )
}

const USAGE: &str = "Usage: frame [--format json|xml|csv] [--time <seconds>] [--track <n>] [--overwrite] <input> --output <path>";

struct Args {
    format: String,
    time: (bool, u128, u128, u32), // neg, A, B, k
    track: u64,
    overwrite: bool,
    input: String,
    output: String,
}

fn parse_time(s: &str) -> Option<(bool, u128, u128, u32)> {
    let mut chars = s.as_bytes();
    let mut neg = false;
    if chars.first() == Some(&b'-') {
        neg = true;
        chars = &chars[1..];
    }
    // integer part
    let mut i = 0;
    while i < chars.len() && chars[i].is_ascii_digit() { i += 1; }
    if i == 0 || i > 12 { return None; }
    let int_part = &chars[..i];
    let a: u128 = std::str::from_utf8(int_part).ok()?.parse().ok()?;
    let mut rest = &chars[i..];
    let mut b: u128 = 0;
    let mut k: u32 = 0;
    if !rest.is_empty() {
        if rest[0] != b'.' { return None; }
        rest = &rest[1..];
        let mut j = 0;
        while j < rest.len() && rest[j].is_ascii_digit() { j += 1; }
        if j == 0 || j > 18 { return None; }
        if j != rest.len() { return None; }
        k = j as u32;
        b = std::str::from_utf8(&rest[..j]).ok()?.parse().ok()?;
    }
    Some((neg, a, b, k))
}

fn parse_args(args: &[String]) -> Result<Args, ()> {
    let mut format = "json".to_string();
    let mut time: (bool, u128, u128, u32) = (false, 0, 0, 0);
    let mut track: u64 = 1;
    let mut overwrite = false;
    let mut output: Option<String> = None;
    let mut positional: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--overwrite" {
            overwrite = true;
            i += 1;
            continue;
        }
        if let Some(rest) = a.strip_prefix("--overwrite=") {
            let _ = rest;
            overwrite = true;
            i += 1;
            continue;
        }
        if a.starts_with("--") {
            let (name, inline_val) = match a.find('=') {
                Some(p) => (&a[..p], Some(a[p+1..].to_string())),
                None => (a.as_str(), None),
            };
            let value = if let Some(v) = inline_val {
                Some(v)
            } else {
                if i + 1 >= args.len() { return Err(()); }
                i += 1;
                Some(args[i].clone())
            };
            let value = value.unwrap();
            match name {
                "--format" => {
                    if value != "json" && value != "xml" && value != "csv" { return Err(()); }
                    format = value;
                }
                "--time" => {
                    match parse_time(&value) {
                        Some(t) => time = t,
                        None => return Err(()),
                    }
                }
                "--track" => {
                    if value.is_empty() || !value.bytes().all(|c| c.is_ascii_digit()) { return Err(()); }
                    let v: u64 = value.parse().map_err(|_| ())?;
                    if v == 0 { return Err(()); }
                    track = v;
                }
                "--output" => {
                    output = Some(value);
                }
                _ => return Err(()),
            }
            i += 1;
        } else if a.starts_with('-') && a.len() > 1 {
            return Err(());
        } else {
            positional.push(a.clone());
            i += 1;
        }
    }
    if positional.len() != 1 { return Err(()); }
    let output = match output { Some(o) => o, None => return Err(()) };
    Ok(Args {
        format,
        time,
        track,
        overwrite,
        input: positional[0].clone(),
        output,
    })
}

fn normalize_path(p: &str) -> String {
    let path = Path::new(p);
    let abs: PathBuf = if path.is_absolute() {
        path.to_path_buf()
    } else {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        cwd.join(path)
    };
    let mut comps: Vec<std::path::Component> = Vec::new();
    for c in abs.components() {
        match c {
            std::path::Component::ParentDir => {
                if let Some(last) = comps.last() {
                    if *last != std::path::Component::RootDir {
                        comps.pop();
                    }
                }
            }
            std::path::Component::CurDir => {}
            other => comps.push(other),
        }
    }
    let mut res = PathBuf::new();
    for c in comps {
        res.push(c.as_os_str());
    }
    res.to_string_lossy().to_string()
}

// ---------- box parsing ----------

struct BoxInfo {
    typ: [u8; 4],
    header_len: usize,
    content_start: usize,
    content_len: usize,
    box_end: usize,
}

fn parse_box(data: &[u8], start: usize, region_end: usize) -> R<BoxInfo> {
    if start + 8 > region_end {
        return Err(corrupt("invalid_header", "box header truncated"));
    }
    let size32 = u32::from_be_bytes([data[start], data[start+1], data[start+2], data[start+3]]) as u64;
    let typ = [data[start+4], data[start+5], data[start+6], data[start+7]];
    let (header_len, size): (usize, u64);
    if size32 == 1 {
        if start + 16 > region_end {
            return Err(corrupt("invalid_header", "box header truncated"));
        }
        let big = u64::from_be_bytes([
            data[start+8], data[start+9], data[start+10], data[start+11],
            data[start+12], data[start+13], data[start+14], data[start+15],
        ]);
        header_len = 16;
        size = big;
    } else if size32 == 0 {
        header_len = 8;
        size = (region_end - start) as u64;
    } else {
        header_len = 8;
        size = size32;
    }
    if size < header_len as u64 {
        return Err(corrupt("invalid_header", "box size smaller than header"));
    }
    let box_end = start + size as usize;
    if box_end > region_end {
        return Err(corrupt("truncated", "box extends beyond region"));
    }
    Ok(BoxInfo {
        typ,
        header_len,
        content_start: start + header_len,
        content_len: box_end - start - header_len,
        box_end,
    })
}

fn iter_boxes(data: &[u8], start: usize, end: usize) -> R<Vec<BoxInfo>> {
    let mut v = Vec::new();
    let mut pos = start;
    while pos < end {
        let b = parse_box(data, pos, end)?;
        pos = b.box_end;
        v.push(b);
    }
    Ok(v)
}

fn find_box<'a>(boxes: &'a [BoxInfo], typ: &[u8;4]) -> Option<&'a BoxInfo> {
    boxes.iter().find(|b| &b.typ == typ)
}

struct SttsEntry { count: u32, delta: u32 }
struct CttsEntry { count: u32, offset: i32 }
struct StscEntry { first_chunk: u32, samples_per_chunk: u32, sdi: u32 }

struct TrackInfo {
    codec_type: String,
    timescale: u32,
    e: i64,
    stsd_entries: Vec<(usize, usize, [u8;4])>, // offset(abs), size, fourcc
    stts: Vec<SttsEntry>,
    ctts: Vec<CttsEntry>,
    stss: Option<Vec<u32>>,
    stsc: Vec<StscEntry>,
    sample_sizes: Vec<u32>, // expanded per-sample
    chunk_offsets: Vec<u64>,
    usable: bool,
}

fn read_u32(d: &[u8], o: usize) -> R<u32> {
    if o + 4 > d.len() { return Err(corrupt("truncated", "truncated field")); }
    Ok(u32::from_be_bytes([d[o], d[o+1], d[o+2], d[o+3]]))
}
fn read_u64(d: &[u8], o: usize) -> R<u64> {
    if o + 8 > d.len() { return Err(corrupt("truncated", "truncated field")); }
    Ok(u64::from_be_bytes([d[o],d[o+1],d[o+2],d[o+3],d[o+4],d[o+5],d[o+6],d[o+7]]))
}

fn parse_track(data: &[u8], trak: &BoxInfo, selected: bool) -> R<TrackInfo> {
    let trak_content = &data[trak.content_start..trak.box_end];
    let trak_boxes = iter_boxes(data, trak.content_start, trak.box_end)?;
    let mdia = match find_box(&trak_boxes, b"mdia") {
        Some(m) => m,
        None => {
            if selected { return Err(corrupt("missing_required_box", "missing mdia")); }
            return Ok(TrackInfo{codec_type:"data".into(),timescale:0,e:0,stsd_entries:vec![],stts:vec![],ctts:vec![],stss:None,stsc:vec![],sample_sizes:vec![],chunk_offsets:vec![],usable:false});
        }
    };
    let mdia_boxes = iter_boxes(data, mdia.content_start, mdia.box_end)?;
    let mdhd = find_box(&mdia_boxes, b"mdhd");
    let hdlr = find_box(&mdia_boxes, b"hdlr");

    let hdlr = match hdlr {
        Some(h) => h,
        None => {
            if selected { return Err(corrupt("missing_required_box", "missing hdlr")); }
            return Ok(TrackInfo{codec_type:"data".into(),timescale:0,e:0,stsd_entries:vec![],stts:vec![],ctts:vec![],stss:None,stsc:vec![],sample_sizes:vec![],chunk_offsets:vec![],usable:false});
        }
    };
    let hc = &data[hdlr.content_start..hdlr.box_end];
    if hc.len() < 12 {
        if selected { return Err(corrupt("truncated", "hdlr truncated")); }
        return Ok(TrackInfo{codec_type:"data".into(),timescale:0,e:0,stsd_entries:vec![],stts:vec![],ctts:vec![],stss:None,stsc:vec![],sample_sizes:vec![],chunk_offsets:vec![],usable:false});
    }
    let htype = &hc[8..12];
    let codec_type = match htype {
        b"vide" => "video",
        b"soun" => "audio",
        b"text" | b"subt" | b"sbtl" => "subtitle",
        _ => "data",
    }.to_string();

    let mdhd = match mdhd {
        Some(m) => m,
        None => {
            if selected { return Err(corrupt("missing_required_box", "missing mdhd")); }
            return Ok(TrackInfo{codec_type,timescale:0,e:0,stsd_entries:vec![],stts:vec![],ctts:vec![],stss:None,stsc:vec![],sample_sizes:vec![],chunk_offsets:vec![],usable:false});
        }
    };
    let mc = &data[mdhd.content_start..mdhd.box_end];
    if mc.is_empty() {
        return Err(corrupt("truncated", "mdhd truncated"));
    }
    let version = mc[0];
    let timescale = match version {
        0 => read_u32(mc, 12)?,
        1 => read_u32(mc, 20)?,
        _ => return Err(corrupt("invalid_header", "bad mdhd version")),
    };
    if timescale == 0 {
        return Err(corrupt("invalid_header", "zero timescale"));
    }

    // elst
    let mut e: i64 = 0;
    if let Some(edts) = find_box(&trak_boxes, b"edts") {
        let edts_boxes = iter_boxes(data, edts.content_start, edts.box_end)?;
        if let Some(elst) = find_box(&edts_boxes, b"elst") {
            let ec = &data[elst.content_start..elst.box_end];
            if ec.len() < 1 { return Err(corrupt("truncated", "elst truncated")); }
            let ver = ec[0];
            let count = read_u32(ec, 4)?;
            let mut off = 8usize;
            let mut found = false;
            for _ in 0..count {
                let media_time: i64;
                if ver == 1 {
                    if off + 16 > ec.len() { return Err(corrupt("truncated", "elst truncated")); }
                    media_time = read_u64(ec, off+8)? as i64;
                    off += 16;
                } else {
                    if off + 8 > ec.len() { return Err(corrupt("truncated", "elst truncated")); }
                    media_time = read_u32(ec, off+4)? as i32 as i64;
                    off += 8;
                }
                if !found && media_time >= 0 {
                    e = media_time;
                    found = true;
                }
            }
        }
    }

    if !selected {
        return Ok(TrackInfo{codec_type,timescale,e,stsd_entries:vec![],stts:vec![],ctts:vec![],stss:None,stsc:vec![],sample_sizes:vec![],chunk_offsets:vec![],usable:true});
    }

    let minf = find_box(&mdia_boxes, b"minf").ok_or_else(|| corrupt("missing_required_box", "missing minf"))?;
    let minf_boxes = iter_boxes(data, minf.content_start, minf.box_end)?;
    let stbl = find_box(&minf_boxes, b"stbl").ok_or_else(|| corrupt("missing_required_box", "missing stbl"))?;
    let stbl_boxes = iter_boxes(data, stbl.content_start, stbl.box_end)?;

    let stsd = find_box(&stbl_boxes, b"stsd").ok_or_else(|| corrupt("missing_required_box", "missing stsd"))?;
    let sc = &data[stsd.content_start..stsd.box_end];
    if sc.len() < 8 { return Err(corrupt("truncated", "stsd truncated")); }
    let entry_count = read_u32(sc, 4)?;
    let mut stsd_entries = Vec::new();
    let mut pos = 8usize;
    for _ in 0..entry_count {
        if pos + 8 > sc.len() { return Err(corrupt("truncated", "stsd entry truncated")); }
        let esize = read_u32(sc, pos)? as usize;
        let fourcc = [sc[pos+4], sc[pos+5], sc[pos+6], sc[pos+7]];
        if esize < 8 || pos + esize > sc.len() { return Err(corrupt("truncated", "stsd entry truncated")); }
        stsd_entries.push((stsd.content_start + pos, esize, fourcc));
        pos += esize;
    }

    let stts_box = find_box(&stbl_boxes, b"stts").ok_or_else(|| corrupt("missing_required_box", "missing stts"))?;
    let tc = &data[stts_box.content_start..stts_box.box_end];
    if tc.len() < 8 { return Err(corrupt("truncated", "stts truncated")); }
    let scount = read_u32(tc, 4)?;
    if 8usize + (scount as usize).saturating_mul(8) > tc.len() { return Err(corrupt("truncated", "stts truncated")); }
    let mut stts = Vec::new();
    let mut p = 8usize;
    for _ in 0..scount {
        let count = read_u32(tc, p)?;
        let delta = read_u32(tc, p+4)?;
        stts.push(SttsEntry{count, delta});
        p += 8;
    }

    let mut ctts = Vec::new();
    if let Some(cb) = find_box(&stbl_boxes, b"ctts") {
        let cc = &data[cb.content_start..cb.box_end];
        if cc.is_empty() { return Err(corrupt("truncated", "ctts truncated")); }
        let ver = cc[0];
        if ver != 0 && ver != 1 { return Err(corrupt("invalid_header", "bad ctts version")); }
        let count = read_u32(cc, 4)?;
        if 8usize + (count as usize).saturating_mul(8) > cc.len() { return Err(corrupt("truncated", "ctts truncated")); }
        let mut p = 8usize;
        for _ in 0..count {
            let c = read_u32(cc, p)?;
            let o = read_u32(cc, p+4)?;
            let off = if ver == 1 { o as i32 } else { o as i32 };
            ctts.push(CttsEntry{count:c, offset: off});
            p += 8;
        }
    }

    let mut stss = None;
    if let Some(sb) = find_box(&stbl_boxes, b"stss") {
        let sd = &data[sb.content_start..sb.box_end];
        if sd.len() < 4 { return Err(corrupt("truncated", "stss truncated")); }
        let count = read_u32(sd, 4)?;
        if 8usize + (count as usize).saturating_mul(4) > sd.len() { return Err(corrupt("truncated", "stss truncated")); }
        let mut v = Vec::new();
        let mut p = 8usize;
        for _ in 0..count {
            v.push(read_u32(sd, p)?);
            p += 4;
        }
        stss = Some(v);
    }

    let stsc_box = find_box(&stbl_boxes, b"stsc").ok_or_else(|| corrupt("missing_required_box", "missing stsc"))?;
    let scc = &data[stsc_box.content_start..stsc_box.box_end];
    if scc.len() < 8 { return Err(corrupt("truncated", "stsc truncated")); }
    let cnt = read_u32(scc, 4)?;
    if 8usize + (cnt as usize).saturating_mul(12) > scc.len() { return Err(corrupt("truncated", "stsc truncated")); }
    let mut stsc = Vec::new();
    let mut p = 8usize;
    for _ in 0..cnt {
        let fc = read_u32(scc, p)?;
        let spc = read_u32(scc, p+4)?;
        let sdi = read_u32(scc, p+8)?;
        stsc.push(StscEntry{first_chunk: fc, samples_per_chunk: spc, sdi});
        p += 12;
    }

    let stsz_box = find_box(&stbl_boxes, b"stsz").ok_or_else(|| corrupt("missing_required_box", "missing stsz"))?;
    let zc = &data[stsz_box.content_start..stsz_box.box_end];
    if zc.len() < 12 { return Err(corrupt("truncated", "stsz truncated")); }
    let sample_size = read_u32(zc, 4)?;
    let sample_count = read_u32(zc, 8)?;
    let mut sample_sizes = Vec::new();
    if sample_size == 0 {
        if 12usize + (sample_count as usize).saturating_mul(4) > zc.len() { return Err(corrupt("truncated", "stsz truncated")); }
        let mut p = 12usize;
        for _ in 0..sample_count {
            sample_sizes.push(read_u32(zc, p)?);
            p += 4;
        }
    } else {
        sample_sizes = vec![sample_size; sample_count as usize];
    }

    let mut chunk_offsets = Vec::new();
    if let Some(cb) = find_box(&stbl_boxes, b"stco") {
        let cc = &data[cb.content_start..cb.box_end];
        if cc.len() < 8 { return Err(corrupt("truncated", "stco truncated")); }
        let cnt = read_u32(cc, 4)?;
        if 8usize + (cnt as usize).saturating_mul(4) > cc.len() { return Err(corrupt("truncated", "stco truncated")); }
        let mut p = 8usize;
        for _ in 0..cnt {
            chunk_offsets.push(read_u32(cc, p)? as u64);
            p += 4;
        }
    } else if let Some(cb) = find_box(&stbl_boxes, b"co64") {
        let cc = &data[cb.content_start..cb.box_end];
        if cc.len() < 8 { return Err(corrupt("truncated", "co64 truncated")); }
        let cnt = read_u32(cc, 4)?;
        if 8usize + (cnt as usize).saturating_mul(8) > cc.len() { return Err(corrupt("truncated", "co64 truncated")); }
        let mut p = 8usize;
        for _ in 0..cnt {
            chunk_offsets.push(read_u64(cc, p)?);
            p += 8;
        }
    } else {
        return Err(corrupt("missing_required_box", "missing stco/co64"));
    }

    let _ = trak_content;
    Ok(TrackInfo{codec_type, timescale, e, stsd_entries, stts, ctts, stss, stsc, sample_sizes, chunk_offsets, usable:true})
}

struct SampleLoc { offset: u64, size: u32, sdi: u32 }

fn locate_sample(ti: &TrackInfo, idx: usize) -> R<SampleLoc> {
    // idx is 0-based
    let mut remaining = idx;
    let mut chunk_num = 1u32;
    loop {
        if (chunk_num as usize) > ti.chunk_offsets.len() {
            return Err(corrupt("truncated", "sample location beyond chunks"));
        }
        // find stsc entry
        let mut spc = 1u32;
        let mut sdi = 1u32;
        for e in &ti.stsc {
            if e.first_chunk <= chunk_num {
                spc = e.samples_per_chunk;
                sdi = e.sdi;
            }
        }
        if (remaining as u32) < spc {
            // sample is in this chunk, at position `remaining`
            let base = ti.chunk_offsets[(chunk_num - 1) as usize];
            let mut off = base;
            let first_sample_idx = idx - remaining;
            for s in 0..remaining {
                off += ti.sample_sizes[first_sample_idx + s] as u64;
            }
            let size = ti.sample_sizes[idx];
            return Ok(SampleLoc{offset: off, size, sdi});
        } else {
            remaining -= spc as usize;
            chunk_num += 1;
        }
    }
}

fn round6(num: i128, den: i128) -> (bool, String) {
    // compute num/den rounded to 6 decimal digits, half away from zero
    // return (is_negative, formatted abs string without sign)
    let neg = (num < 0) != (den < 0) && num != 0;
    let num_abs = num.unsigned_abs();
    let den_abs = den.unsigned_abs();
    // value * 10^6 = num_abs*10^6/den_abs, round half away from zero
    let scaled = num_abs * 1_000_000u128;
    let mut q = scaled / den_abs;
    let r = scaled % den_abs;
    if r * 2 >= den_abs {
        q += 1;
    }
    let intpart = q / 1_000_000;
    let frac = q % 1_000_000;
    let s = format!("{}.{:06}", intpart, frac);
    let is_zero = q == 0;
    (neg && !is_zero, s)
}


fn select_keyframe(
    raw_pts: &[i64],
    keyframes: &[usize],
    e_val: i64,
    timescale: i64,
    t_num: u128,
    pow10k_i128: i128,
) -> R<(i64, usize)> {
    // compute p_i <= t for each keyframe via (raw_pts - e)*10^k <= t_num*timescale
    let rhs: Option<i128> = {
        let tn = t_num as i128;
        let ts = timescale as i128;
        tn.checked_mul(ts)
    };

    let mut best_le: Option<(i64, usize)> = None; // (num = raw-E, idx) max num
    let mut best_min: Option<(i64, usize)> = None; // min num

    for &ki in keyframes {
        let numer = raw_pts[ki] - e_val; // i64, fits since both i64
        // compare numer * 10^k <= t_num*timescale
        let lhs: i128 = match (numer as i128).checked_mul(pow10k_i128) {
            Some(v) => v,
            None => return Err(invalid_arg("invalid_range", "time overflow")),
        };
        let le = match rhs {
            Some(r) => lhs <= r,
            None => true, // overflow -> t larger than every p_i
        };
        if le {
            match best_le {
                None => best_le = Some((numer, ki)),
                Some((bn, bi)) => {
                    if numer > bn || (numer == bn && ki < bi) {
                        best_le = Some((numer, ki));
                    }
                }
            }
        }
        match best_min {
            None => best_min = Some((numer, ki)),
            Some((bn, bi)) => {
                if numer < bn || (numer == bn && ki < bi) {
                    best_min = Some((numer, ki));
                }
            }
        }
    }

    Ok(best_le.or(best_min).unwrap())
}

fn run() -> R<String> {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(&raw_args) {
        Ok(a) => a,
        Err(()) => return Err(invalid_arg("__usage__", "usage")),
    };

    // negative time check (stage 1.5)
    if args.time.0 {
        return Err(invalid_arg("invalid_range", "negative time"));
    }

    let input_data = match std::fs::read(&args.input) {
        Ok(d) => d,
        Err(e) => {
            if e.kind() == std::io::ErrorKind::NotFound {
                return Err(io_err("file_not_found", "input file not found"));
            } else {
                return Err(io_err("io_error", "failed to read input"));
            }
        }
    };

    let in_norm = normalize_path(&args.input);
    let out_norm = normalize_path(&args.output);
    if in_norm == out_norm {
        return Err(io_err("output_is_input", "output path same as input"));
    }

    if Path::new(&args.output).exists() && !args.overwrite {
        return Err(io_err("output_exists", "output file exists"));
    }

    // container parsing
    let data = &input_data[..];
    let top_boxes = iter_boxes(data, 0, data.len())?;
    let allowed: &[&[u8;4]] = &[b"ftyp", b"moov", b"mdat", b"free", b"skip", b"wide", b"pnot", b"uuid", b"meta"];
    let mut ok_format = false;
    for b in top_boxes.iter().take(8) {
        if allowed.iter().any(|a| **a == b.typ) {
            ok_format = true;
            break;
        }
    }
    if !ok_format {
        return Err(unsupported("unsupported_format", "not a recognized container"));
    }
    let moov = find_box(&top_boxes, b"moov").ok_or_else(|| corrupt("missing_required_box", "missing moov"))?;
    let moov_boxes = iter_boxes(data, moov.content_start, moov.box_end)?;
    let traks: Vec<&BoxInfo> = moov_boxes.iter().filter(|b| &b.typ == b"trak").collect();

    // determine video track stream indices
    let mut video_stream_indices: Vec<usize> = Vec::new();
    let mut track_infos_cache: Vec<Option<TrackInfo>> = Vec::with_capacity(traks.len());
    for (i, t) in traks.iter().enumerate() {
        let ti = parse_track(data, t, false)?;
        if ti.codec_type == "video" {
            video_stream_indices.push(i);
        }
        track_infos_cache.push(Some(ti));
    }

    if video_stream_indices.is_empty() {
        return Err(unsupported("no_video_track", "no video track"));
    }
    if (args.track as usize) > video_stream_indices.len() {
        return Err(invalid_arg("track_out_of_range", "track out of range"));
    }
    let stream_index = video_stream_indices[(args.track - 1) as usize];
    let selected_trak = traks[stream_index];
    let ti = parse_track(data, selected_trak, true)?;
    if !ti.usable {
        return Err(corrupt("missing_required_box", "selected track unusable"));
    }

    let sample_count = ti.sample_sizes.len();
    if sample_count == 0 {
        return Err(corrupt("no_keyframe", "no samples"));
    }

    // expand dts
    let mut dts: Vec<i64> = Vec::with_capacity(sample_count);
    {
        let mut cur: i64 = 0;
        let mut produced = 0usize;
        for e in &ti.stts {
            for _ in 0..e.count {
                if produced >= sample_count { break; }
                dts.push(cur);
                cur = cur.checked_add(e.delta as i64).ok_or_else(|| corrupt("invalid_header", "dts overflow"))?;
                produced += 1;
            }
        }
        while dts.len() < sample_count {
            dts.push(cur);
        }
        dts.truncate(sample_count);
    }

    // expand cto
    let mut cto: Vec<i64> = vec![0i64; sample_count];
    if !ti.ctts.is_empty() {
        let mut idx = 0usize;
        'outer: for e in &ti.ctts {
            for _ in 0..e.count {
                if idx >= sample_count { break 'outer; }
                cto[idx] = e.offset as i64;
                idx += 1;
            }
        }
    }

    let mut raw_pts: Vec<i64> = Vec::with_capacity(sample_count);
    for i in 0..sample_count {
        let v = dts[i].checked_add(cto[i]).ok_or_else(|| corrupt("invalid_header", "pts overflow"))?;
        raw_pts.push(v);
    }

    // keyframes
    let keyframes: Vec<usize> = match &ti.stss {
        Some(list) => {
            let mut v = Vec::new();
            for &s in list {
                if s == 0 || (s as usize) > sample_count {
                    return Err(corrupt("invalid_header", "stss sample out of range"));
                }
                v.push((s - 1) as usize);
            }
            if v.is_empty() {
                return Err(corrupt("no_keyframe", "no keyframes"));
            }
            v
        }
        None => (0..sample_count).collect(),
    };

    // requested time rational
    let (_, ta, tb, tk) = args.time;
    let pow10k: u128 = 10u128.pow(tk);
    let t_num: u128 = ta.checked_mul(pow10k).and_then(|x| x.checked_add(tb)).ok_or_else(|| invalid_arg("invalid_range", "time overflow"))?;

    let timescale = ti.timescale as i64;
    let e_val = ti.e;

    let pow10k_i128 = pow10k as i128;
    let (sel_numer, sel_idx) =
        select_keyframe(&raw_pts, &keyframes, e_val, timescale, t_num, pow10k_i128)?;

    // locate sample
    let loc = locate_sample(&ti, sel_idx)?;
    if loc.offset.checked_add(loc.size as u64).map(|end| end > data.len() as u64).unwrap_or(true) {
        return Err(corrupt("truncated", "sample data beyond file"));
    }
    let sample_bytes = data[loc.offset as usize..(loc.offset as usize + loc.size as usize)].to_vec();

    // find stsd entry by sdi (1-based)
    if loc.sdi == 0 || (loc.sdi as usize) > ti.stsd_entries.len() {
        return Err(corrupt("invalid_header", "bad sample description index"));
    }
    let (entry_off, entry_size, fourcc) = ti.stsd_entries[(loc.sdi - 1) as usize];
    if &fourcc != b"avc1" {
        return Err(unsupported("unsupported_codec", "not avc1"));
    }
    // search for avcC starting at offset 86 from entry start
    if entry_off + 86 > entry_off + entry_size {
        return Err(corrupt("missing_required_box", "no avcC"));
    }
    let child_start = entry_off + 86;
    let child_end = entry_off + entry_size;
    let child_boxes = if child_start < child_end { iter_boxes(data, child_start, child_end)? } else { vec![] };
    let avcc = find_box(&child_boxes, b"avcC").ok_or_else(|| corrupt("missing_required_box", "no avcC"))?;
    let ac = &data[avcc.content_start..avcc.box_end];
    if ac.len() < 6 {
        return Err(corrupt("truncated", "avcC truncated"));
    }
    if ac[0] != 1 {
        return Err(corrupt("invalid_header", "bad avcC version"));
    }
    let length_size_minus_one = ac[4] & 0x03;
    if length_size_minus_one == 2 {
        return Err(corrupt("invalid_header", "bad nal length size"));
    }
    let nal_length_size = (length_size_minus_one + 1) as usize;
    let sps_count = ac[5] & 0x1F;
    if sps_count == 0 {
        return Err(corrupt("missing_required_box", "no SPS"));
    }
    let mut p = 6usize;
    let mut sps_list = Vec::new();
    for _ in 0..sps_count {
        if p + 2 > ac.len() { return Err(corrupt("truncated", "avcC truncated")); }
        let len = u16::from_be_bytes([ac[p], ac[p+1]]) as usize;
        p += 2;
        if p + len > ac.len() { return Err(corrupt("truncated", "avcC truncated")); }
        sps_list.push(ac[p..p+len].to_vec());
        p += len;
    }
    if p >= ac.len() { return Err(corrupt("truncated", "avcC truncated")); }
    let pps_count = ac[p];
    p += 1;
    let mut pps_list = Vec::new();
    for _ in 0..pps_count {
        if p + 2 > ac.len() { return Err(corrupt("truncated", "avcC truncated")); }
        let len = u16::from_be_bytes([ac[p], ac[p+1]]) as usize;
        p += 2;
        if p + len > ac.len() { return Err(corrupt("truncated", "avcC truncated")); }
        pps_list.push(ac[p..p+len].to_vec());
        p += len;
    }

    let config = h264::Config { sps: sps_list, pps: pps_list, nal_length_size };
    let au = h264::AccessUnitIn { data: sample_bytes, pts: raw_pts[sel_idx], dts: dts[sel_idx] };
    let (backend_id, frames) = h264::decode("h264", &config, &[au], ti.timescale, None)?;
    if frames.len() != 1 {
        return Err(verify_failed("mismatch", "backend did not return exactly 1 frame"));
    }
    let frame = &frames[0];

    let w = frame.width as usize;
    let h = frame.height as usize;

    let matrix = match frame.color.matrix_coefficients {
        Some(1) => 709,
        Some(5) | Some(6) => 601,
        None | Some(2) => 601,
        _ => return Err(unsupported("unsupported_color_matrix", "unsupported matrix")),
    };
    let full = frame.color.full_range;

    let yp = &frame.planes[0];
    let up = &frame.planes[1];
    let vp = &frame.planes[2];

    let clip = |v: i32| -> u8 { if v < 0 { 0 } else if v > 255 { 255 } else { v as u8 } };

    let mut image_data: Vec<u8> = Vec::with_capacity(h * (1 + w * 3));
    for y in 0..h {
        image_data.push(0u8);
        for x in 0..w {
            let yv = yp.data[y * yp.stride as usize + x] as i32;
            let cu = up.data[(y >> 1) * up.stride as usize + (x >> 1)] as i32;
            let cv = vp.data[(y >> 1) * vp.stride as usize + (x >> 1)] as i32;
            let uc = cu - 128;
            let vc = cv - 128;
            let (r, g, b);
            if !full && matrix == 601 {
                let y16 = yv - 16;
                r = clip((298*y16 + 409*vc + 128) >> 8);
                g = clip((298*y16 - 100*uc - 208*vc + 128) >> 8);
                b = clip((298*y16 + 516*uc + 128) >> 8);
            } else if !full && matrix == 709 {
                let y16 = yv - 16;
                r = clip((298*y16 + 459*vc + 128) >> 8);
                g = clip((298*y16 - 55*uc - 136*vc + 128) >> 8);
                b = clip((298*y16 + 541*uc + 128) >> 8);
            } else if full && matrix == 601 {
                r = clip((256*yv + 359*vc + 128) >> 8);
                g = clip((256*yv - 88*uc - 183*vc + 128) >> 8);
                b = clip((256*yv + 454*uc + 128) >> 8);
            } else {
                r = clip((256*yv + 403*vc + 128) >> 8);
                g = clip((256*yv - 48*uc - 120*vc + 128) >> 8);
                b = clip((256*yv + 475*uc + 128) >> 8);
            }
            image_data.push(r);
            image_data.push(g);
            image_data.push(b);
        }
    }

    let png_bytes = write_png(w as u32, h as u32, &image_data);

    // Write to a temp file in the same directory as the output, run the exit
    // verification against the temp file, and only then rename it onto the
    // output path (spec 0.2 §2.4 / §9). Until the rename succeeds the output
    // path is never touched, so a pre-existing file keeps its original
    // contents on any failure, with or without --overwrite.
    let temp_path = format!("{}.part", args.output);
    // clean any stale temp file
    let _ = std::fs::remove_file(&temp_path);
    if let Err(e) = std::fs::write(&temp_path, &png_bytes) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(io_err("write_failed", &format!("failed to write temp output: {}", e)));
    }

    // exit verification (against the temp file)
    let verify = verify_png(&temp_path, w as u32, h as u32, &image_data);
    if verify.is_err() {
        let _ = std::fs::remove_file(&temp_path);
        return Err(verify_failed("mismatch", "output verification failed"));
    }

    if let Err(e) = std::fs::rename(&temp_path, &args.output) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(io_err("write_failed", &format!("failed to rename temp output to final path: {}", e)));
    }

    // build report
    let requested = round6(t_num as i128, pow10k_i128);
    let actual = round6(sel_numer as i128, timescale as i128);

    let requested_str = if requested.0 { format!("-{}", requested.1) } else { requested.1 };
    let actual_str = if actual.0 { format!("-{}", actual.1) } else { actual.1 };

    let output_size = png_bytes.len();

    let report = Report {
        track_index: stream_index,
        codec_name: "h264".to_string(),
        backend_id,
        requested_time: requested_str,
        actual_time: actual_str,
        sample_index: sel_idx,
        width: w,
        height: h,
        output_size,
    };

    Ok(match args.format.as_str() {
        "json" => report.to_json(),
        "xml" => report.to_xml(),
        _ => report.to_csv(),
    })
}

struct Report {
    track_index: usize,
    codec_name: String,
    backend_id: String,
    requested_time: String,
    actual_time: String,
    sample_index: usize,
    width: usize,
    height: usize,
    output_size: usize,
}

impl Report {
    fn to_json(&self) -> String {
        let mut s = String::new();
        s.push_str("{\n");
        s.push_str("  \"frame\": {\n");
        s.push_str(&format!("    \"track_index\": {},\n", self.track_index));
        s.push_str(&format!("    \"codec_name\": \"{}\",\n", json_escape(&self.codec_name)));
        s.push_str(&format!("    \"backend_id\": \"{}\",\n", json_escape(&self.backend_id)));
        s.push_str(&format!("    \"requested_time\": {},\n", self.requested_time));
        s.push_str(&format!("    \"actual_time\": {},\n", self.actual_time));
        s.push_str(&format!("    \"sample_index\": {},\n", self.sample_index));
        s.push_str(&format!("    \"width\": {},\n", self.width));
        s.push_str(&format!("    \"height\": {},\n", self.height));
        s.push_str(&format!("    \"output_size\": {}\n", self.output_size));
        s.push_str("  }\n");
        s.push_str("}\n");
        s
    }
    fn to_xml(&self) -> String {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<omva><frame track_index=\"{}\" codec_name=\"{}\" backend_id=\"{}\" requested_time=\"{}\" actual_time=\"{}\" sample_index=\"{}\" width=\"{}\" height=\"{}\" output_size=\"{}\" /></omva>\n",
            self.track_index,
            xml_escape(&self.codec_name),
            xml_escape(&self.backend_id),
            self.requested_time,
            self.actual_time,
            self.sample_index,
            self.width,
            self.height,
            self.output_size,
        )
    }
    fn to_csv(&self) -> String {
        format!(
            "frame, {}, {}, {}, {}, {}, {}, {}, {}, {}\n",
            self.track_index,
            csv_escape(&self.codec_name),
            csv_escape(&self.backend_id),
            self.requested_time,
            self.actual_time,
            self.sample_index,
            self.width,
            self.height,
            self.output_size,
        )
    }
}

const CRC_TABLE_SIZE: usize = 256;

fn crc32_table() -> [u32; CRC_TABLE_SIZE] {
    let mut table = [0u32; CRC_TABLE_SIZE];
    for n in 0..256u32 {
        let mut c = n;
        for _ in 0..8 {
            if c & 1 != 0 {
                c = 0xEDB88320 ^ (c >> 1);
            } else {
                c >>= 1;
            }
        }
        table[n as usize] = c;
    }
    table
}

fn crc32(data: &[u8]) -> u32 {
    let table = crc32_table();
    let mut c: u32 = 0xFFFFFFFF;
    for &b in data {
        c = table[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    c ^ 0xFFFFFFFF
}

fn adler32(data: &[u8]) -> u32 {
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    const MOD: u32 = 65521;
    for &byte in data {
        a = (a + byte as u32) % MOD;
        b = (b + a) % MOD;
    }
    (b << 16) | a
}

fn deflate_stored(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(0x78);
    out.push(0x01);
    if data.is_empty() {
        out.push(0x01);
        out.extend_from_slice(&[0,0]);
        out.extend_from_slice(&[0xFF,0xFF]);
    } else {
        let mut pos = 0;
        while pos < data.len() {
            let remaining = data.len() - pos;
            let blen = remaining.min(65535);
            let is_final = pos + blen == data.len();
            out.push(if is_final {1} else {0});
            let len = blen as u16;
            let nlen = !len;
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&nlen.to_le_bytes());
            out.extend_from_slice(&data[pos..pos+blen]);
            pos += blen;
        }
    }
    let adler = adler32(data);
    out.extend_from_slice(&adler.to_be_bytes());
    out
}

fn write_chunk(out: &mut Vec<u8>, typ: &[u8;4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let mut td = Vec::with_capacity(4 + data.len());
    td.extend_from_slice(typ);
    td.extend_from_slice(data);
    out.extend_from_slice(&td);
    let crc = crc32(&td);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn write_png(w: u32, h: u32, image_data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.push(8);
    ihdr.push(2);
    ihdr.push(0);
    ihdr.push(0);
    ihdr.push(0);
    write_chunk(&mut out, b"IHDR", &ihdr);
    let idat = deflate_stored(image_data);
    write_chunk(&mut out, b"IDAT", &idat);
    write_chunk(&mut out, b"IEND", &[]);
    out
}

fn verify_png(path: &str, w: u32, h: u32, expected: &[u8]) -> Result<(), ()> {
    let data = std::fs::read(path).map_err(|_| ())?;
    if data.len() < 8 || &data[0..8] != &[137,80,78,71,13,10,26,10] { return Err(()); }
    let mut pos = 8usize;
    let mut chunks = Vec::new();
    while pos + 8 <= data.len() {
        let len = u32::from_be_bytes([data[pos],data[pos+1],data[pos+2],data[pos+3]]) as usize;
        let typ = [data[pos+4],data[pos+5],data[pos+6],data[pos+7]];
        if pos + 12 + len > data.len() { return Err(()); }
        let cdata = &data[pos+8..pos+8+len];
        let crc_stored = u32::from_be_bytes([data[pos+8+len],data[pos+9+len],data[pos+10+len],data[pos+11+len]]);
        let mut td = Vec::with_capacity(4+len);
        td.extend_from_slice(&typ);
        td.extend_from_slice(cdata);
        if crc32(&td) != crc_stored { return Err(()); }
        chunks.push((typ, cdata.to_vec()));
        pos += 12 + len;
    }
    if chunks.len() != 3 { return Err(()); }
    if &chunks[0].0 != b"IHDR" || &chunks[1].0 != b"IDAT" || &chunks[2].0 != b"IEND" { return Err(()); }
    let ihdr = &chunks[0].1;
    if ihdr.len() < 13 { return Err(()); }
    let fw = u32::from_be_bytes([ihdr[0],ihdr[1],ihdr[2],ihdr[3]]);
    let fh = u32::from_be_bytes([ihdr[4],ihdr[5],ihdr[6],ihdr[7]]);
    if fw != w || fh != h { return Err(()); }
    let idat = &chunks[1].1;
    if idat.len() < 6 || idat[0] != 0x78 || idat[1] != 0x01 { return Err(()); }
    let body = &idat[2..idat.len()-4];
    let trailer = &idat[idat.len()-4..];
    let mut reassembled = Vec::new();
    let mut bp = 0usize;
    loop {
        if bp + 5 > body.len() { return Err(()); }
        let final_flag = body[bp];
        let len = u16::from_le_bytes([body[bp+1], body[bp+2]]) as usize;
        let nlen = u16::from_le_bytes([body[bp+3], body[bp+4]]);
        if nlen != !(len as u16) { return Err(()); }
        bp += 5;
        if bp + len > body.len() { return Err(()); }
        reassembled.extend_from_slice(&body[bp..bp+len]);
        bp += len;
        if final_flag == 1 { break; }
    }
    if bp != body.len() { return Err(()); }
    let adler_expected = u32::from_be_bytes([trailer[0],trailer[1],trailer[2],trailer[3]]);
    if adler32(&reassembled) != adler_expected { return Err(()); }
    if reassembled != expected { return Err(()); }
    Ok(())
}

fn real_main() -> i32 {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let mut rec = usage::Usage::start("frame", &["--format", "--time", "--track", "--overwrite", "--output"]);

    let parsed = parse_args(&raw_args);
    let args = match parsed {
        Ok(a) => a,
        Err(()) => {
            eprintln!("{}", USAGE);
            rec.set_end("usage", None);
            return 2;
        }
    };

    rec.set_files(&[&args.input, &args.output]);

    match run() {
        Ok(report) => {
            println!("{}", report);
            rec.set_end("ok", None);
            0
        }
        Err(e) => {
            if e.code == "__usage__" {
                eprintln!("{}", USAGE);
                rec.set_end("usage", None);
                return 2;
            }
            eprintln!("{}", err_json(&e));
            rec.set_end(&e.category, Some(&e.code));
            1
        }
    }
}

fn main() {
    std::process::exit(real_main());
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::h264::{decode, AccessUnitIn, Config};

    #[test]
    fn select_keyframe_normal_case_selects_expected_index() {
        let raw_pts: Vec<i64> = vec![0, 90000, 180000];
        let keyframes: Vec<usize> = vec![0, 1, 2];

        let result = select_keyframe(&raw_pts, &keyframes, 0, 90000, 1u128, 1i128);

        match result {
            Ok((_, idx)) => assert_eq!(idx, 1),
            Err(e) => panic!("expected Ok, got category={} code={}", e.category, e.code),
        }
    }

    #[test]
    fn select_keyframe_overflow_is_structured_error_not_panic() {
        let raw_pts: Vec<i64> = vec![9_000_000_000_000_000_000];
        let keyframes: Vec<usize> = vec![0];
        let pow10k_i128: i128 = 10i128.pow(20);

        let result = select_keyframe(&raw_pts, &keyframes, 0, 90000, 1u128, pow10k_i128);

        match result {
            Err(e) => assert_eq!(e.category, "invalid_argument"),
            Ok(v) => panic!("expected overflow to be a structured error, got Ok({:?})", v),
        }
    }

    #[test]
    fn h264_non_idr_nal_is_rejected() {
        const SPS: [u8; 25] = [
            0x67, 0x64, 0x00, 0x1e, 0xac, 0xd9, 0x40, 0xa0, 0x3d, 0xb0, 0x11, 0x00, 0x00, 0x03,
            0x00, 0x01, 0x00, 0x00, 0x03, 0x00, 0x3c, 0x0f, 0x16, 0x2d, 0x96,
        ];
        const PPS: [u8; 6] = [0x68, 0xeb, 0xe3, 0xcb, 0x22, 0xc0];
        let non_idr_nal: [u8; 2] = [0x41, 0xE0];

        let mut au_data = Vec::new();
        au_data.extend_from_slice(&(non_idr_nal.len() as u32).to_be_bytes());
        au_data.extend_from_slice(&non_idr_nal);

        let config = Config {
            sps: vec![SPS.to_vec()],
            pps: vec![PPS.to_vec()],
            nal_length_size: 4,
        };
        let au = AccessUnitIn {
            data: au_data,
            pts: 0,
            dts: 0,
        };

        let result = decode("h264", &config, &[au], 90000, None);

        // The request starts at a non-IDR access unit: there is no
        // decoding start point (backend contract 0.3 §7.7).
        match result {
            Err(e) => {
                assert_eq!(e.category, "unsupported_format");
                assert_eq!(e.code, "non_idr_start_not_supported");
            }
            Ok(_) => panic!("expected non_idr_start_not_supported error"),
        }
    }
}
